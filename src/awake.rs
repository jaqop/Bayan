//! Keeps the PC from going to sleep while a command runs. Asked for by hand,
//! for one command of one pane; the screen may still turn off.
//!
//! Which command it is comes from the state of the pane, never from the text
//! of the command: a program inside it can clear or change that.

use std::time::{Duration, Instant};

/// What goes on in a pane.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Work {
    /// A shell that waits for a command.
    Idle,
    /// A shell that runs one, known by its text or not.
    Command,
    /// The pane was opened on a program and shows no prompt of a shell.
    Program,
    /// A shell that never said where its prompt is.
    Unknown,
    Ended,
}

/// What a pane's user asked for.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum Wish {
    #[default]
    Nothing,
    /// Nothing ran yet: the next command is meant.
    Next,
    /// The command that runs. `next` if it was awaited, not running already.
    Command { since: Instant, next: bool },
    /// For as long as the pane's own program runs.
    Program,
    /// As long as the pane, unless its shell shows a prompt after all: it is
    /// better to stay awake too long than to sleep in the middle of the work.
    Blind,
}

/// A command shorter than this does not use up a wish for the next one: a
/// blank line, or the `cd` before the build.
const BRIEF: Duration = Duration::from_secs(5);

impl Wish {
    /// The palette's row: on, or off if it was on in any way.
    pub fn toggled(self, work: Work, now: Instant) -> Wish {
        match (self, work) {
            (Wish::Nothing, Work::Idle) => Wish::Next,
            (Wish::Nothing, Work::Command) => Wish::Command {
                since: now,
                next: false,
            },
            (Wish::Nothing, Work::Program) => Wish::Program,
            (Wish::Nothing, Work::Unknown) => Wish::Blind,
            _ => Wish::Nothing,
        }
    }

    /// The wish, now that this goes on in the pane.
    pub fn after(self, work: Work, now: Instant) -> Wish {
        match (self, work) {
            (_, Work::Ended) => Wish::Nothing,
            (Wish::Next | Wish::Blind, Work::Command) => Wish::Command {
                since: now,
                next: true,
            },
            (Wish::Blind, Work::Idle) => Wish::Next,
            (Wish::Command { since, next }, Work::Idle | Work::Program) => {
                if next && now.saturating_duration_since(since) < BRIEF {
                    Wish::Next
                } else {
                    Wish::Nothing
                }
            }
            (wish, _) => wish,
        }
    }

    /// Does it keep the PC awake now?
    pub fn holds(self) -> bool {
        !matches!(self, Wish::Nothing | Wish::Next)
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

    fn secs(n: u64) -> Duration {
        Duration::from_secs(n)
    }

    #[test]
    fn a_running_command_is_held_until_it_ends() {
        let t = Instant::now();
        let on = Wish::Nothing.toggled(Work::Command, t);
        assert!(on.holds());
        assert_eq!(on.after(Work::Command, t + secs(9)), on);
        assert_eq!(on.after(Work::Idle, t + secs(1)), Wish::Nothing);
        assert_eq!(on.after(Work::Ended, t), Wish::Nothing);
        assert_eq!(on.toggled(Work::Command, t), Wish::Nothing, "by hand");
    }

    #[test]
    fn at_a_prompt_the_next_long_command_is_meant() {
        let t = Instant::now();
        let armed = Wish::Nothing.toggled(Work::Idle, t);
        assert_eq!(armed, Wish::Next);
        assert!(!armed.holds(), "an idle prompt keeps nothing awake");
        assert_eq!(armed.after(Work::Idle, t), Wish::Next);
        let on = armed.after(Work::Command, t);
        assert!(on.holds());
        assert_eq!(on.after(Work::Idle, t + secs(1)), Wish::Next, "a cd");
        assert_eq!(on.after(Work::Idle, t + secs(60)), Wish::Nothing);
        assert_eq!(armed.toggled(Work::Idle, t), Wish::Nothing);
    }

    #[test]
    fn a_program_is_held_until_its_pane_ends() {
        let t = Instant::now();
        let on = Wish::Nothing.toggled(Work::Program, t);
        // an ssh tab: the commands typed on the other side change nothing
        for work in [Work::Idle, Work::Command, Work::Program] {
            assert_eq!(on.after(work, t), on);
        }
        assert_eq!(on.after(Work::Ended, t), Wish::Nothing);
        // asked at the prompt on the other side, it is for a command there
        let there = Wish::Nothing.toggled(Work::Idle, t);
        assert!(there.after(Work::Command, t).holds());
    }

    #[test]
    fn a_shell_without_marks_is_held_until_it_shows_a_prompt() {
        let t = Instant::now();
        let on = Wish::Nothing.toggled(Work::Unknown, t);
        assert!(on.holds());
        assert_eq!(on.after(Work::Unknown, t + secs(9999)), on);
        assert_eq!(on.after(Work::Idle, t), Wish::Next, "it was starting");
    }

    #[cfg(windows)]
    #[test]
    fn windows_takes_the_request() {
        assert!(Hold::start().is_some());
    }
}
