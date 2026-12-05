//! The environment a woken client starts with.
//!
//! A woken bot's turns are real work, recorded by its own hooks, so the child must not look
//! like one of FULI's internal sessions: [`FULI_INTERNAL_ENV`] is never passed on. The child
//! inherits the service's environment (`fuli_clients::live_run` cannot remove a variable), so
//! when the service itself carries the marker it is overridden with `0`, which every hook reads
//! as "not internal".

use fuli_clients::Launch;
use fuli_domain::FULI_INTERNAL_ENV;

/// Sets the request's extra variables on `launch` and every fallback behind it, and drops any
/// internal marker. The adapter's own variables win over the extras: the caller only adds
/// call-chain variables and must not change how the client is started.
pub(crate) fn prepare(launch: &mut Launch, extra: &[(String, String)], inherited_internal: bool) {
    let mut next = Some(launch);
    while let Some(l) = next {
        l.env.retain(|(k, _)| !is_internal(k));
        let mut add: Vec<(String, String)> = extra
            .iter()
            .filter(|(k, _)| is_settable(k) && !is_internal(k))
            .filter(|(k, _)| !l.env.iter().any(|(have, _)| same_key(have, k)))
            .cloned()
            .collect();
        if inherited_internal {
            add.push((FULI_INTERNAL_ENV.to_string(), "0".to_string()));
        }
        l.env.extend(add);
        next = l.fallback.as_deref_mut();
    }
}

fn is_internal(key: &str) -> bool {
    same_key(key, FULI_INTERNAL_ENV)
}

/// Windows variable names ignore case.
fn same_key(a: &str, b: &str) -> bool {
    if cfg!(windows) {
        a.eq_ignore_ascii_case(b)
    } else {
        a == b
    }
}

/// A name `Command::env` accepts without panicking or misbehaving.
fn is_settable(key: &str) -> bool {
    !key.is_empty() && !key.contains(['=', '\0'])
}

#[cfg(test)]
mod tests {
    use fuli_clients::live_run::PlainText;

    use super::*;

    fn launch(env: &[(&str, &str)]) -> Launch {
        Launch {
            program: "fake".into(),
            args: Vec::new(),
            env: env
                .iter()
                .map(|(k, v)| (k.to_string(), v.to_string()))
                .collect(),
            display: "fake".into(),
            driver: Box::new(PlainText::default()),
            login_command: None,
            fallback: None,
        }
    }

    fn pairs(list: &[(&str, &str)]) -> Vec<(String, String)> {
        list.iter()
            .map(|(k, v)| (k.to_string(), v.to_string()))
            .collect()
    }

    #[test]
    fn extras_are_added_and_the_internal_marker_is_dropped() {
        let mut l = launch(&[(FULI_INTERNAL_ENV, "1"), ("CLIENT_OWN", "a")]);
        l.fallback = Some(Box::new(launch(&[(FULI_INTERNAL_ENV, "1")])));
        let extra = pairs(&[
            ("FULI_TRACE_ID", "t-1"),
            (FULI_INTERNAL_ENV, "1"),
            ("CLIENT_OWN", "override"),
            ("BAD=NAME", "x"),
            ("", "x"),
        ]);
        prepare(&mut l, &extra, false);
        assert_eq!(
            l.env,
            pairs(&[("CLIENT_OWN", "a"), ("FULI_TRACE_ID", "t-1")])
        );
        let fb = l.fallback.as_ref().unwrap();
        assert_eq!(
            fb.env,
            pairs(&[("FULI_TRACE_ID", "t-1"), ("CLIENT_OWN", "override")])
        );
    }

    #[test]
    fn an_inherited_marker_is_switched_off() {
        let mut l = launch(&[]);
        prepare(&mut l, &[], true);
        assert_eq!(l.env, pairs(&[(FULI_INTERNAL_ENV, "0")]));
        assert!(!fuli_clients::hook_event::is_fuli_internal_value(Some("0")));
    }
}
