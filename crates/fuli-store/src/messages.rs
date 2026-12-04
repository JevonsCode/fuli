//! Mail between bots: questions that expect a reply, and notices that do not.

use rusqlite::{OptionalExtension, params};

use fuli_domain::{Message, MessageKind, MessageStatus, new_id, normalize_client_id, now_rfc3339};

use crate::error::{StoreError, StoreResult};
use crate::store::{Store, given, not_found, parse_column, placeholders, require_text};

const MESSAGE_COLS: &str = "id, project_id, kind, from_bot, from_client, from_session, to_bot, body, \
     reply, status, fail_reason, created_at, delivered_at, answered_at";

fn row_to_message(r: &rusqlite::Row<'_>) -> rusqlite::Result<Message> {
    Ok(Message {
        id: r.get(0)?,
        project_id: r.get(1)?,
        kind: parse_column(r.get(2)?, MessageKind::parse, "message kind")?,
        from_bot: r.get(3)?,
        from_client: r.get(4)?,
        from_session: r.get(5)?,
        to_bot: r.get(6)?,
        body: r.get(7)?,
        reply: r.get(8)?,
        status: parse_column(r.get(9)?, MessageStatus::parse, "message status")?,
        fail_reason: r.get(10)?,
        created_at: r.get(11)?,
        delivered_at: r.get(12)?,
        answered_at: r.get(13)?,
    })
}

/// A message to send.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct MessageInput {
    pub project_id: Option<String>,
    pub kind: MessageKind,
    pub from_bot: Option<String>,
    pub from_client: String,
    pub from_session: String,
    pub to_bot: String,
    pub body: String,
}

impl Store {
    /// Queues a message for a bot.
    pub fn send_message(&self, input: &MessageInput) -> StoreResult<Message> {
        let body = require_text("message body", &input.body)?;
        self.require_bot(&input.to_bot)?;
        let from_bot = given(input.from_bot.as_deref());
        if let Some(b) = &from_bot {
            self.require_bot(b)?;
        }
        let project_id = given(input.project_id.as_deref());
        if let Some(p) = &project_id {
            self.require_project(p)?;
        }
        let from_client = if input.from_client.trim().is_empty() {
            String::new()
        } else {
            normalize_client_id(&input.from_client)
        };
        let id = new_id();
        self.conn.execute(
            "INSERT INTO messages (id, project_id, kind, from_bot, from_client, from_session, to_bot, body,
                 status, created_at)
             VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8, 'queued', ?9)",
            params![
                id,
                project_id,
                input.kind.as_str(),
                from_bot,
                from_client,
                input.from_session.trim(),
                input.to_bot,
                body,
                now_rfc3339()
            ],
        )?;
        self.require_message(&id)
    }

    pub fn get_message(&self, id: &str) -> StoreResult<Option<Message>> {
        self.conn
            .query_row(
                &format!("SELECT {MESSAGE_COLS} FROM messages WHERE id = ?1"),
                [id],
                row_to_message,
            )
            .optional()
            .map_err(Into::into)
    }

    fn require_message(&self, id: &str) -> StoreResult<Message> {
        self.get_message(id)?
            .ok_or_else(|| not_found("message", id))
    }

    /// A bot's mail, oldest first. Open mail is queued or delivered.
    pub fn inbox(&self, to_bot: &str, open_only: bool, limit: usize) -> StoreResult<Vec<Message>> {
        let mut stmt = self.conn.prepare(&format!(
            "SELECT {MESSAGE_COLS} FROM messages
             WHERE to_bot = ?1 AND (?2 = 0 OR status IN ('queued', 'delivered'))
             ORDER BY created_at, rowid LIMIT ?3"
        ))?;
        let rows = stmt
            .query_map(params![to_bot, open_only, limit as i64], row_to_message)?
            .collect::<Result<Vec<_>, _>>()?;
        Ok(rows)
    }

    /// Messages the bot has not been shown yet.
    pub fn unread_count(&self, to_bot: &str) -> StoreResult<usize> {
        let n: i64 = self.conn.query_row(
            "SELECT COUNT(*) FROM messages WHERE to_bot = ?1 AND status = 'queued'",
            [to_bot],
            |r| r.get(0),
        )?;
        Ok(n as usize)
    }

    /// Marks queued messages as shown to their bot. Returns how many changed; messages in
    /// any other state are left alone.
    pub fn mark_delivered(&self, ids: &[String]) -> StoreResult<usize> {
        if ids.is_empty() {
            return Ok(0);
        }
        let now = now_rfc3339();
        let mut values: Vec<&str> = vec![now.as_str()];
        values.extend(ids.iter().map(String::as_str));
        let changed = self.conn.execute(
            &format!(
                "UPDATE messages SET status = 'delivered', delivered_at = ?1
                 WHERE status = 'queued' AND id IN ({})",
                placeholders(ids.len())
            ),
            rusqlite::params_from_iter(values),
        )?;
        Ok(changed)
    }

    /// Stores the reply to a message. A message is answered once.
    pub fn answer_message(&self, id: &str, reply: &str) -> StoreResult<Message> {
        let reply = require_text("reply", reply)?;
        let current = self.require_message(id)?;
        if current.status == MessageStatus::Answered {
            return Err(StoreError::InvalidInput(format!(
                "message {id} is already answered"
            )));
        }
        let now = now_rfc3339();
        self.conn.execute(
            "UPDATE messages SET status = 'answered', reply = ?2, answered_at = ?3, fail_reason = '',
                 delivered_at = COALESCE(delivered_at, ?3)
             WHERE id = ?1",
            params![id, reply, now],
        )?;
        self.require_message(id)
    }

    /// Records that waking the receiver produced nothing, and why.
    pub fn fail_message(&self, id: &str, reason: &str) -> StoreResult<Message> {
        let current = self.require_message(id)?;
        if current.status == MessageStatus::Answered {
            return Err(StoreError::InvalidInput(format!(
                "message {id} is already answered"
            )));
        }
        self.conn.execute(
            "UPDATE messages SET status = 'failed', fail_reason = ?2 WHERE id = ?1",
            params![id, reason.trim()],
        )?;
        self.require_message(id)
    }

    /// What a bot sent, newest first.
    pub fn outbox(&self, from_bot: &str, limit: usize) -> StoreResult<Vec<Message>> {
        let mut stmt = self.conn.prepare(&format!(
            "SELECT {MESSAGE_COLS} FROM messages WHERE from_bot = ?1
             ORDER BY created_at DESC, rowid DESC LIMIT ?2"
        ))?;
        let rows = stmt
            .query_map(params![from_bot, limit as i64], row_to_message)?
            .collect::<Result<Vec<_>, _>>()?;
        Ok(rows)
    }

    /// Sends one notice to every other live bot on the project.
    pub fn notify_project(
        &self,
        project_id: &str,
        from_bot: Option<&str>,
        from_client: &str,
        from_session: &str,
        body: &str,
    ) -> StoreResult<Vec<Message>> {
        require_text("message body", body)?;
        self.require_project(project_id)?;
        let sender = given(from_bot);
        let receivers: Vec<String> = self
            .bots_of_project(project_id)?
            .into_iter()
            .map(|(bot, _)| bot.id)
            .filter(|id| Some(id) != sender.as_ref())
            .collect();
        self.in_transaction(|s| {
            receivers
                .into_iter()
                .map(|to_bot| {
                    s.send_message(&MessageInput {
                        project_id: Some(project_id.to_string()),
                        kind: MessageKind::Notice,
                        from_bot: sender.clone(),
                        from_client: from_client.to_string(),
                        from_session: from_session.to_string(),
                        to_bot,
                        body: body.to_string(),
                    })
                })
                .collect()
        })
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::test_support::{bot, project, store};
    use fuli_domain::BotRole;

    fn ask(from: Option<&str>, to: &str, body: &str) -> MessageInput {
        MessageInput {
            project_id: None,
            kind: MessageKind::Ask,
            from_bot: from.map(str::to_string),
            from_client: "Claude".into(),
            from_session: "s1".into(),
            to_bot: to.into(),
            body: body.into(),
        }
    }

    #[test]
    fn the_inbox_moves_from_queued_to_delivered_to_answered() {
        let s = store();
        let a = bot(&s, "A");
        let b = bot(&s, "B");
        let first = s
            .send_message(&ask(Some(&a.id), &b.id, "first question"))
            .unwrap();
        let second = s
            .send_message(&ask(Some(&a.id), &b.id, "second question"))
            .unwrap();
        assert_eq!(
            (first.status, first.from_client.as_str()),
            (MessageStatus::Queued, "claude-code")
        );
        assert_eq!(s.unread_count(&b.id).unwrap(), 2);

        assert_eq!(
            s.mark_delivered(std::slice::from_ref(&first.id)).unwrap(),
            1
        );
        assert_eq!(
            s.mark_delivered(std::slice::from_ref(&first.id)).unwrap(),
            0
        );
        assert_eq!(s.unread_count(&b.id).unwrap(), 1);
        let open: Vec<String> = s
            .inbox(&b.id, true, 10)
            .unwrap()
            .into_iter()
            .map(|m| m.body)
            .collect();
        assert_eq!(open, ["first question", "second question"]);

        let answered = s.answer_message(&first.id, "here is the answer").unwrap();
        assert_eq!(answered.status, MessageStatus::Answered);
        assert_eq!(answered.reply.as_deref(), Some("here is the answer"));
        assert!(answered.answered_at.is_some());
        assert!(matches!(
            s.answer_message(&first.id, "again"),
            Err(StoreError::InvalidInput(_))
        ));
        assert_eq!(s.inbox(&b.id, true, 10).unwrap().len(), 1);
        assert_eq!(s.inbox(&b.id, false, 10).unwrap().len(), 2);

        let failed = s.fail_message(&second.id, "client did not start").unwrap();
        assert_eq!(
            (failed.status, failed.fail_reason.as_str()),
            (MessageStatus::Failed, "client did not start")
        );
        assert!(s.inbox(&b.id, true, 10).unwrap().is_empty());
        assert_eq!(s.outbox(&a.id, 10).unwrap()[0].id, second.id);
    }

    #[test]
    fn a_message_needs_a_body_and_a_known_receiver() {
        let s = store();
        let a = bot(&s, "A");
        assert!(matches!(
            s.send_message(&ask(None, &a.id, "  ")),
            Err(StoreError::InvalidInput(_))
        ));
        assert!(matches!(
            s.send_message(&ask(None, "missing", "hi")),
            Err(StoreError::NotFound(_))
        ));
    }

    #[test]
    fn a_project_notice_reaches_every_other_bot_but_not_the_sender() {
        let s = store();
        let p = project(&s, "P");
        let sender = bot(&s, "Sender");
        let others: Vec<_> = ["X", "Y"].iter().map(|n| bot(&s, n)).collect();
        let archived = bot(&s, "Archived");
        for b in others.iter().chain([&sender, &archived]) {
            s.join_project(&b.id, &p.id, BotRole::Member).unwrap();
        }
        s.set_bot_archived(&archived.id, true).unwrap();
        let sent = s
            .notify_project(&p.id, Some(&sender.id), "codex", "s1", "schema changed")
            .unwrap();
        assert_eq!(sent.len(), 2);
        assert!(
            sent.iter()
                .all(|m| m.kind == MessageKind::Notice && m.to_bot != sender.id)
        );
        assert!(
            sent.iter()
                .all(|m| m.project_id.as_deref() == Some(p.id.as_str()))
        );
        assert_eq!(s.unread_count(&sender.id).unwrap(), 0);
        assert_eq!(
            s.notify_project(&p.id, None, "", "", "from the person")
                .unwrap()
                .len(),
            3
        );
    }
}
