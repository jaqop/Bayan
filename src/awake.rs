//! Keeps the PC from going to sleep while a command runs. Asked for by hand,
//! for one command of one pane; the screen may still turn off.

/// What a pane's user asked for.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub enum Wish {
    #[default]
    Nothing,
    /// Nothing ran yet: the next command is meant.
    Next,
    /// This command, which runs now.
    Until(Running),
}

/// A command that runs: its text, and when it began if the shell says so,
/// which tells it from the same command run again.
pub type Running = (String, Option<std::time::Instant>);

impl Wish {
    /// The palette's row: on for the command that runs or the next one, or off.
    pub fn toggled(&self, running: Option<Running>) -> Wish {
        match (self, running) {
            (Wish::Nothing, Some(command)) => Wish::Until(command),
            (Wish::Nothing, None) => Wish::Next,
            _ => Wish::Nothing,
        }
    }

    /// The wish now that `running` runs: it ends with its command.
    pub fn after(self, running: Option<Running>) -> Wish {
        match (self, running) {
            (Wish::Next, Some(command)) => Wish::Until(command),
            (Wish::Until(command), now) if now.as_ref() != Some(&command) => Wish::Nothing,
            (wish, _) => wish,
        }
    }

    pub fn holds(&self) -> bool {
        matches!(self, Wish::Until(_))
    }
}

/// Windows keeps the PC awake for as long as this lives, and lists the reason
/// under `powercfg /requests`. A request of the whole process, not of the
/// thread that made it, and it ends with the process whatever happens.
#[cfg(windows)]
pub struct Hold(windows_sys::Win32::Foundation::HANDLE);

#[cfg(windows)]
impl Hold {
    /// `None` when Windows refuses.
    pub fn start() -> Option<Hold> {
        use windows_sys::Win32::Foundation::INVALID_HANDLE_VALUE;
        use windows_sys::Win32::System::Power::{
            PowerCreateRequest, PowerRequestSystemRequired, PowerSetRequest,
        };
        use windows_sys::Win32::System::Threading::{
            POWER_REQUEST_CONTEXT_SIMPLE_STRING, REASON_CONTEXT, REASON_CONTEXT_0,
        };
        let mut reason: Vec<u16> = "Bayan: a command is running\0".encode_utf16().collect();
        let context = REASON_CONTEXT {
            Version: 0, // POWER_REQUEST_CONTEXT_VERSION
            Flags: POWER_REQUEST_CONTEXT_SIMPLE_STRING,
            Reason: REASON_CONTEXT_0 {
                SimpleReasonString: reason.as_mut_ptr(),
            },
        };
        // SAFETY: `context` and the string it points to live across the call,
        // which copies them.
        let handle = unsafe { PowerCreateRequest(&context) };
        if handle.is_null() || handle == INVALID_HANDLE_VALUE {
            return None;
        }
        let hold = Hold(handle);
        // SAFETY: a live handle from PowerCreateRequest. `hold` closes it.
        let set = unsafe { PowerSetRequest(handle, PowerRequestSystemRequired) };
        (set != 0).then_some(hold)
    }
}

#[cfg(windows)]
impl Drop for Hold {
    fn drop(&mut self) {
        // SAFETY: the handle is ours and is closed once. Closing a power
        // request's last handle ends the request.
        unsafe { windows_sys::Win32::Foundation::CloseHandle(self.0) };
    }
}

#[cfg(not(windows))]
pub struct Hold;

#[cfg(not(windows))]
impl Hold {
    pub fn start() -> Option<Hold> {
        None
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_wish_lasts_for_one_command() {
        let first = std::time::Instant::now();
        let again = first + std::time::Duration::from_secs(1);
        let build = |at| Some(("cargo build".to_string(), Some(at)));

        let on = Wish::Nothing.toggled(build(first));
        assert!(on.holds());
        assert!(on.clone().after(build(first)).holds());
        assert_eq!(on.clone().after(None), Wish::Nothing);
        let next = on.clone().after(build(again));
        assert_eq!(next, Wish::Nothing, "the same line, run a second time");
        assert_eq!(on.toggled(build(first)), Wish::Nothing, "off by hand");
    }

    #[test]
    fn with_nothing_running_the_next_command_is_meant() {
        let armed = Wish::Nothing.toggled(None);
        assert_eq!(armed, Wish::Next);
        assert!(!armed.holds(), "an idle prompt keeps nothing awake");
        assert_eq!(armed.clone().after(None), Wish::Next);
        assert!(armed.clone().after(Some(("make".into(), None))).holds());
        assert_eq!(armed.toggled(None), Wish::Nothing);
    }

    #[cfg(windows)]
    #[test]
    fn windows_takes_the_request() {
        assert!(Hold::start().is_some());
    }
}
