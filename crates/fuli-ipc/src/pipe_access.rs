//! Who may open the daemon's pipe on Windows.
//!
//! By default a named pipe admits only callers that run with the person's full token. Some
//! clients run their hooks in a sandbox: DSH starts each hook with a write-restricted token
//! at Low integrity, whose restricting list holds the logon session's SID. Windows checks
//! such a caller twice (its normal SIDs, then its restricting SIDs) and also checks its
//! integrity level, so the pipe must name all three or the hook is refused and the turn is
//! lost.
//!
//! The pipe therefore admits: SYSTEM and administrators (as by default), the person's own
//! account, and, for reading and writing only, processes of the same logon session, Low
//! integrity included. A process of another person or another logon session still cannot
//! connect. The person agreed to this on 2026-12-10, knowing that other Low-integrity
//! programs of their own login can now reach FULI too.

use std::io;

use interprocess::os::windows::security_descriptor::SecurityDescriptor;
use widestring::U16CString;
use windows_sys::Win32::Foundation::{CloseHandle, HANDLE, LocalFree};
use windows_sys::Win32::Security::Authorization::ConvertSidToStringSidW;
use windows_sys::Win32::Security::{
    GetTokenInformation, PSID, TOKEN_GROUPS, TOKEN_QUERY, TOKEN_USER, TokenGroups, TokenUser,
};
use windows_sys::Win32::System::Threading::{GetCurrentProcess, OpenProcessToken};

/// `SE_GROUP_LOGON_ID`: the group attribute that marks the logon session's SID.
const SE_GROUP_LOGON_ID: u32 = 0xC000_0000;

/// The pipe's security descriptor: see the module text.
pub fn same_login_descriptor() -> io::Result<SecurityDescriptor> {
    let sids = token_sids()?;
    let sddl = same_login_sddl(&sids.user, sids.logon.as_deref());
    let wide =
        U16CString::from_str(&sddl).map_err(|e| io::Error::new(io::ErrorKind::InvalidInput, e))?;
    SecurityDescriptor::deserialize(&wide)
}

/// The descriptor in Windows' string form. Without a logon SID (a service account, say)
/// only the account itself is named, at Low integrity still, which is what it was before
/// minus the default read access for Everyone and anonymous callers.
pub(crate) fn same_login_sddl(user: &str, logon: Option<&str>) -> String {
    let mut dacl = format!("D:P(A;;GA;;;SY)(A;;GA;;;BA)(A;;GA;;;{user})");
    if let Some(logon) = logon {
        dacl.push_str(&format!("(A;;GRGW;;;{logon})"));
    }
    // A Low mandatory label with no-write-up: Low-integrity callers may write to the pipe.
    format!("{dacl}S:(ML;;NW;;;LW)")
}

struct TokenSids {
    user: String,
    logon: Option<String>,
}

fn token_sids() -> io::Result<TokenSids> {
    let mut token: HANDLE = std::ptr::null_mut();
    // SAFETY: the pseudo handle of the current process needs no closing; `token` is closed below.
    if unsafe { OpenProcessToken(GetCurrentProcess(), TOKEN_QUERY, &mut token) } == 0 {
        return Err(io::Error::last_os_error());
    }
    let result = (|| {
        let user_buf = token_info(token, TokenUser)?;
        // SAFETY: TokenUser fills the buffer with a TOKEN_USER followed by its SID.
        let user = unsafe { &*(user_buf.as_ptr() as *const TOKEN_USER) };
        let user = sid_string(user.User.Sid)?;
        let groups_buf = token_info(token, TokenGroups)?;
        // SAFETY: TokenGroups fills the buffer with a TOKEN_GROUPS and GroupCount entries.
        let groups = unsafe { &*(groups_buf.as_ptr() as *const TOKEN_GROUPS) };
        let entries = unsafe {
            std::slice::from_raw_parts(groups.Groups.as_ptr(), groups.GroupCount as usize)
        };
        let logon = entries
            .iter()
            .find(|g| g.Attributes & SE_GROUP_LOGON_ID == SE_GROUP_LOGON_ID)
            .map(|g| sid_string(g.Sid))
            .transpose()?;
        Ok(TokenSids { user, logon })
    })();
    // SAFETY: `token` came from OpenProcessToken above.
    unsafe { CloseHandle(token) };
    result
}

/// One kind of token information, in a buffer aligned for the structs read from it.
fn token_info(token: HANDLE, class: i32) -> io::Result<Vec<u64>> {
    let mut needed = 0u32;
    // SAFETY: a size query with no buffer; it fails with ERROR_INSUFFICIENT_BUFFER.
    unsafe { GetTokenInformation(token, class, std::ptr::null_mut(), 0, &mut needed) };
    if needed == 0 {
        return Err(io::Error::last_os_error());
    }
    let mut buf = vec![0u64; (needed as usize).div_ceil(8)];
    // SAFETY: the buffer holds at least `needed` bytes.
    let ok =
        unsafe { GetTokenInformation(token, class, buf.as_mut_ptr().cast(), needed, &mut needed) };
    if ok == 0 {
        return Err(io::Error::last_os_error());
    }
    Ok(buf)
}

fn sid_string(sid: PSID) -> io::Result<String> {
    let mut text: *mut u16 = std::ptr::null_mut();
    // SAFETY: `sid` points into a live token buffer; the string is freed with LocalFree.
    if unsafe { ConvertSidToStringSidW(sid, &mut text) } == 0 {
        return Err(io::Error::last_os_error());
    }
    // SAFETY: ConvertSidToStringSidW wrote a NUL-terminated string.
    let value = unsafe { widestring::U16CStr::from_ptr_str(text) }.to_string_lossy();
    unsafe { LocalFree(text.cast()) };
    Ok(value)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_pipe_names_the_account_the_logon_session_and_a_low_label() {
        assert_eq!(
            same_login_sddl("S-1-5-21-1-2-3-1001", Some("S-1-5-5-0-12345")),
            "D:P(A;;GA;;;SY)(A;;GA;;;BA)(A;;GA;;;S-1-5-21-1-2-3-1001)\
             (A;;GRGW;;;S-1-5-5-0-12345)S:(ML;;NW;;;LW)"
        );
        assert!(!same_login_sddl("S-1-5-21-1", None).contains("S-1-5-5-"));
    }

    #[test]
    fn this_process_gets_a_descriptor_naming_its_own_account() {
        let sids = token_sids().unwrap();
        assert!(sids.user.starts_with("S-1-5-"), "{}", sids.user);
        same_login_descriptor().unwrap();
    }
}
