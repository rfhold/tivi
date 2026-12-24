//! Checks the signed-in person's password with PAM.

use std::ffi::{CStr, CString, c_char, c_int, c_void};
use std::path::Path;
use std::ptr;

const SERVICE: &CStr = c"tivi-lock";
const SUCCESS: c_int = 0;
const CONVERSATION_FAILED: c_int = 19;
const HIDDEN_PROMPT: c_int = 1;
const SHOWN_PROMPT: c_int = 2;
const PROBLEM: c_int = 3;
const NOTE: c_int = 4;
const MOST_MESSAGES: c_int = 32;

pub(super) const BROKEN: &str = "Couldn’t check the password. Try again.";

#[derive(Debug, Clone, PartialEq, Eq)]
pub(super) enum Answer {
    Right,
    Wrong(String),
}

#[repr(C)]
struct Message {
    style: c_int,
    text: *const c_char,
}

#[repr(C)]
struct Response {
    text: *mut c_char,
    code: c_int,
}

type Converse =
    extern "C" fn(c_int, *const *const Message, *mut *mut Response, *mut c_void) -> c_int;

#[repr(C)]
struct Conversation {
    converse: Converse,
    data: *mut c_void,
}

#[link(name = "pam")]
unsafe extern "C" {
    fn pam_start(
        service: *const c_char,
        user: *const c_char,
        conversation: *const Conversation,
        handle: *mut *mut c_void,
    ) -> c_int;
    fn pam_authenticate(handle: *mut c_void, flags: c_int) -> c_int;
    fn pam_end(handle: *mut c_void, status: c_int) -> c_int;
}

struct Talk {
    password: CString,
    /// What PAM wants said, such as how long the account is locked for.
    said: Vec<String>,
}

pub(super) fn available() -> bool {
    ["/etc/pam.d", "/usr/lib/pam.d"]
        .iter()
        .any(|folder| Path::new(folder).join("tivi-lock").exists())
}

pub(super) fn check(password: String) -> Answer {
    let Ok(password) = CString::new(password) else {
        return Answer::Wrong(BROKEN.into());
    };
    let Some(user) = user() else {
        return Answer::Wrong(BROKEN.into());
    };
    let mut talk = Talk {
        password,
        said: Vec::new(),
    };
    let conversation = Conversation {
        converse,
        data: (&raw mut talk).cast(),
    };
    let mut handle = ptr::null_mut();
    // SAFETY: every pointer outlives the handle, which ends before returning.
    let result = unsafe {
        let mut result = pam_start(
            SERVICE.as_ptr(),
            user.as_ptr(),
            &raw const conversation,
            &raw mut handle,
        );
        if result == SUCCESS {
            result = pam_authenticate(handle, 0);
            pam_end(handle, result);
        }
        result
    };
    if result == SUCCESS {
        return Answer::Right;
    }
    let said = talk.said.join(" ");
    Answer::Wrong(if said.is_empty() {
        "That password isn’t right.".into()
    } else {
        said
    })
}

/// The account this process runs as, whatever the environment claims.
fn user() -> Option<CString> {
    // SAFETY: the entry is copied before anything else can replace it.
    unsafe {
        let entry = libc::getpwuid(libc::getuid());
        (!entry.is_null()).then(|| CStr::from_ptr((*entry).pw_name).to_owned())
    }
}

/// PAM frees the responses, so they come from the C allocator.
extern "C" fn converse(
    count: c_int,
    messages: *const *const Message,
    responses: *mut *mut Response,
    data: *mut c_void,
) -> c_int {
    if !(1..=MOST_MESSAGES).contains(&count) || data.is_null() {
        return CONVERSATION_FAILED;
    }
    let count = count as usize;
    // SAFETY: PAM passes `count` messages and the `Talk` given to pam_start.
    unsafe {
        let talk = &mut *data.cast::<Talk>();
        let answers = libc::calloc(count, size_of::<Response>()).cast::<Response>();
        if answers.is_null() {
            return CONVERSATION_FAILED;
        }
        for index in 0..count {
            let message = &**messages.add(index);
            match message.style {
                HIDDEN_PROMPT => {
                    (*answers.add(index)).text = libc::strdup(talk.password.as_ptr());
                }
                PROBLEM | NOTE if !message.text.is_null() => {
                    let said = CStr::from_ptr(message.text).to_string_lossy();
                    talk.said.push(said.trim().to_owned());
                }
                // Nothing here can answer an open question; leave it empty.
                SHOWN_PROMPT => {}
                _ => {}
            }
        }
        *responses = answers;
    }
    SUCCESS
}

#[cfg(test)]
mod tests {
    use super::*;

    /// Run as an account whose password is in `TIVI_TEST_PASSWORD`.
    #[test]
    #[ignore = "needs an account with a known password"]
    fn the_installed_service_checks_passwords() {
        assert!(available());
        let right = std::env::var("TIVI_TEST_PASSWORD").unwrap();
        assert_eq!(check(right.clone()), Answer::Right);
        assert!(matches!(check(format!("{right}x")), Answer::Wrong(_)));
    }
}
