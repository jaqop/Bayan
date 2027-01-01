//! Settings to a file and back: Windows' own save and open dialogs, each on a
//! thread of its own, and the check before a file replaces config.json.

use crate::*;
use std::path::Path;

impl App {
    pub(crate) fn save_settings_as(&mut self) {
        self.ask_settings_file(true);
    }

    pub(crate) fn open_settings_from(&mut self) {
        self.ask_settings_file(false);
    }

    fn ask_settings_file(&mut self, save: bool) {
        // an administrator window writes nothing of the user's
        if self.elevated {
            let why = tr(
                "لا يُحفظ الإعداد من نافذة المسؤول.",
                "Settings are not saved from an administrator window.",
            );
            self.report_error(why, "");
            return;
        }
        #[cfg(windows)]
        let owner = self.hwnd().map_or(0, |h| h as usize);
        #[cfg(not(windows))]
        let owner = 0;
        let proxy = self.proxy.clone();
        let started = std::thread::Builder::new()
            .name("bayan-settings-file".into())
            .spawn(move || {
                let Some(path) = ask(save, owner) else { return };
                let at = config::config_path();
                let done = if save {
                    copy_out(&at, &path)
                } else {
                    take_in(&path, &at)
                };
                if let Err(error) = done {
                    let _ = proxy.send_event(UserEvent::SettingsFileFailed { save, error });
                }
            });
        if let Err(error) = started {
            self.settings_file_failed(save, &error.to_string());
        }
    }

    pub(crate) fn settings_file_failed(&mut self, save: bool, error: &str) {
        let title = if save {
            tr("تعذر حفظ الإعدادات", "Could not save settings")
        } else {
            tr("تعذر تحميل الإعدادات", "Could not load settings")
        };
        self.report_error(title, error);
    }
}

/// A copy of the settings file. With none yet, the settings are all default.
fn copy_out(config: &Path, to: &Path) -> Result<(), String> {
    let bytes = match std::fs::read(config) {
        Ok(bytes) => bytes,
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => b"{}\n".to_vec(),
        Err(e) => return Err(e.to_string()),
    };
    config::write_bytes_at(to, &bytes).map_err(|e| e.to_string())
}

/// Put `from` in the settings file's place, once it reads as settings. The
/// file it replaces stays beside it, and the watcher loads the new one.
fn take_in(from: &Path, config: &Path) -> Result<(), String> {
    /// Settings are a few kilobytes.
    const MOST: u64 = 4 * 1024 * 1024;
    let size = std::fs::metadata(from).map_err(|e| e.to_string())?.len();
    if size > MOST {
        return Err(from.display().to_string());
    }
    let bytes = std::fs::read(from).map_err(|e| e.to_string())?;
    config::parse_bytes(&bytes).map_err(|e| format!("{}\n{e}", from.display()))?;
    if let Ok(old) = std::fs::read(config) {
        if old == bytes {
            return Ok(());
        }
        let beside = (1..)
            .map(|n| config.with_file_name(format!("config.before-import-{n}.json")))
            .find(|p| !p.exists());
        let beside = beside.ok_or_else(|| config.display().to_string())?;
        config::write_bytes_at(&beside, &old).map_err(|e| e.to_string())?;
    }
    config::write_bytes_at(config, &bytes).map_err(|e| e.to_string())
}

/// The file the user names. `None` when they change their mind.
#[cfg(windows)]
fn ask(save: bool, owner: usize) -> Option<std::path::PathBuf> {
    use windows::core::{w, HSTRING};
    use windows::Win32::Foundation::HWND;
    use windows::Win32::System::Com::{
        CoCreateInstance, CoInitializeEx, CoTaskMemFree, CLSCTX_INPROC_SERVER,
        COINIT_APARTMENTTHREADED,
    };
    use windows::Win32::UI::Shell::Common::COMDLG_FILTERSPEC;
    use windows::Win32::UI::Shell::{
        FileOpenDialog, FileSaveDialog, IFileDialog, FOS_FORCEFILESYSTEM, SIGDN_FILESYSPATH,
    };
    let kinds = [COMDLG_FILTERSPEC {
        pszName: w!("JSON"),
        pszSpec: w!("*.json"),
    }];
    let class = if save {
        &FileSaveDialog
    } else {
        &FileOpenDialog
    };
    // SAFETY: this thread does nothing else. The dialog is made, shown and
    // released on it, every string outlives its call, and the path Windows
    // allocated is copied before it is freed. `owner` may be gone by now, and
    // then `Show` fails.
    unsafe {
        CoInitializeEx(None, COINIT_APARTMENTTHREADED).ok().ok()?;
        let dialog: IFileDialog = CoCreateInstance(class, None, CLSCTX_INPROC_SERVER).ok()?;
        dialog.SetFileTypes(&kinds).ok()?;
        dialog.SetDefaultExtension(w!("json")).ok()?;
        let options = dialog.GetOptions().ok()?;
        dialog.SetOptions(options | FOS_FORCEFILESYSTEM).ok()?;
        if save {
            dialog
                .SetFileName(&HSTRING::from("bayan-settings.json"))
                .ok()?;
        }
        dialog.Show(Some(HWND(owner as *mut _))).ok()?;
        let name = dialog
            .GetResult()
            .ok()?
            .GetDisplayName(SIGDN_FILESYSPATH)
            .ok()?;
        let path = name.to_string().ok().map(std::path::PathBuf::from);
        CoTaskMemFree(Some(name.0 as *const _));
        path
    }
}

#[cfg(not(windows))]
fn ask(_save: bool, _owner: usize) -> Option<std::path::PathBuf> {
    None
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn settings_go_out_and_come_back_and_the_old_ones_stay() {
        let dir = std::env::temp_dir().join(format!("bayan-settings-file-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).unwrap();
        let (config, file) = (dir.join("config.json"), dir.join("mine.json"));
        let text = |p: &Path| std::fs::read_to_string(p).unwrap();

        copy_out(&config, &file).unwrap();
        assert_eq!(text(&file).trim(), "{}", "nothing set yet");

        std::fs::write(&config, r#"{"font_size":15}"#).unwrap();
        copy_out(&config, &file).unwrap();
        std::fs::write(&config, r#"{"font_size":20}"#).unwrap();
        take_in(&file, &config).unwrap();
        assert_eq!(text(&config), r#"{"font_size":15}"#);
        let old = dir.join("config.before-import-1.json");
        assert_eq!(text(&old), r#"{"font_size":20}"#);

        // a second time keeps the first copy
        std::fs::write(&config, r#"{"font_size":30}"#).unwrap();
        take_in(&file, &config).unwrap();
        assert_eq!(text(&old), r#"{"font_size":20}"#);

        // what is no settings file changes nothing
        std::fs::write(&file, "[1, 2").unwrap();
        assert!(take_in(&file, &config).is_err());
        assert_eq!(text(&config), r#"{"font_size":15}"#);
        std::fs::remove_dir_all(&dir).unwrap();
    }
}
