//! Saved themes: `themes\<name>.json` in the app's data folder, one file per theme, and
//! Export, which asks where to save with Windows' own Save dialog.
//!
//! A theme file is what Settings › System › Theme makes: JSON with the variables' values.
//! The page checks each value when it loads one, so here a theme only has to be JSON, of
//! a sensible size, under a name that can be a file's.

use std::path::PathBuf;

use tauri::AppHandle;

/// Far more than a theme takes (a few dozen short values).
const MAX_BYTES: usize = 64 * 1024;
const MAX_NAME_BYTES: usize = 40;
const MAX_THEMES: usize = 200;

fn dir(_app: &AppHandle) -> Result<PathBuf, String> {
    let base = match crate::dev_var("AW_DATA_DIR") {
        Some(dir) => PathBuf::from(dir),
        None => crate::folders::data().map_err(|e| format!("Themes have no folder: {e}"))?,
    };
    let dir = base.join("themes");
    std::fs::create_dir_all(&dir).map_err(|e| format!("Could not make the themes folder: {e}"))?;
    Ok(dir)
}

/// A name as it can be a file's: letters, digits, spaces, `-` and `_`.
fn clean_name(name: &str) -> String {
    let mut out = String::new();
    for c in name.trim().chars() {
        let c = if c.is_alphanumeric() || c == '-' || c == '_' {
            c
        } else if c.is_whitespace() {
            ' '
        } else {
            continue;
        };
        if c == ' ' && out.ends_with(' ') {
            continue;
        }
        if out.len() + c.len_utf8() > MAX_NAME_BYTES {
            break;
        }
        out.push(c);
    }
    let out = out.trim().to_string();
    // Windows gives a file called NUL or COM1 to a device, whatever its extension: a
    // theme saved under one would go nowhere and be said to be saved.
    if crate::clips::is_device_name(&out) {
        return String::new();
    }
    out
}

fn checked(json: &str) -> Result<(), String> {
    if json.len() > MAX_BYTES {
        return Err("That theme is too big.".into());
    }
    match serde_json::from_str::<serde_json::Value>(json) {
        Ok(serde_json::Value::Object(_)) => Ok(()),
        _ => Err("That is not a theme.".into()),
    }
}

fn names(dir: &std::path::Path) -> Vec<String> {
    let mut names: Vec<String> = std::fs::read_dir(dir)
        .into_iter()
        .flatten()
        .flatten()
        .filter_map(|e| {
            let path = e.path();
            let json = path
                .extension()
                .is_some_and(|x| x.eq_ignore_ascii_case("json"));
            let name = json.then(|| path.file_stem()?.to_str().map(str::to_string))??;
            // Only names this app gives: a file put there under another could be
            // neither read nor deleted by its name.
            (clean_name(&name) == name).then_some(name)
        })
        .collect();
    names.sort_by_key(|n| n.to_lowercase());
    names
}

/// The saved themes' names, in alphabetical order.
#[tauri::command]
pub fn themes(app: AppHandle) -> Result<Vec<String>, String> {
    Ok(names(&dir(&app)?))
}

/// Saves a theme under `name` (in place of one with that name). Gives the name it got.
#[tauri::command]
pub fn save_theme(app: AppHandle, name: String, json: String) -> Result<String, String> {
    let name = clean_name(&name);
    if name.is_empty() {
        return Err("Give the theme a name with letters or digits.".into());
    }
    checked(&json)?;
    let dir = dir(&app)?;
    let path = dir.join(format!("{name}.json"));
    if !path.exists() && names(&dir).len() >= MAX_THEMES {
        return Err(format!(
            "There are {MAX_THEMES} themes already. Delete one first."
        ));
    }
    std::fs::write(&path, json).map_err(|e| format!("Could not save the theme: {e}"))?;
    Ok(name)
}

/// A saved theme's JSON.
#[tauri::command]
pub fn theme(app: AppHandle, name: String) -> Result<String, String> {
    let name = clean_name(&name);
    let path = dir(&app)?.join(format!("{name}.json"));
    let size = std::fs::metadata(&path)
        .map_err(|_| format!("There is no theme named {name}."))?
        .len();
    if size as usize > MAX_BYTES {
        return Err("That theme is too big.".into());
    }
    std::fs::read_to_string(&path).map_err(|e| format!("Could not read the theme: {e}"))
}

#[tauri::command]
pub fn delete_theme(app: AppHandle, name: String) -> Result<(), String> {
    let name = clean_name(&name);
    let path = dir(&app)?.join(format!("{name}.json"));
    match std::fs::remove_file(&path) {
        Ok(()) => Ok(()),
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => Ok(()),
        Err(e) => Err(format!("Could not delete the theme: {e}")),
    }
}

/// Asks where to save a theme file (Windows' Save dialog, starting at `name`.json) and
/// writes it there. Gives the path, or None if the user cancelled.
#[tauri::command]
pub async fn export_theme(
    window: tauri::WebviewWindow,
    name: String,
    json: String,
) -> Result<Option<String>, String> {
    checked(&json)?;
    let suggested = match clean_name(&name) {
        n if n.is_empty() => "anchor-watch-theme".to_string(),
        n => n,
    };
    let owner = window.hwnd().map(|h| h.0 as isize).unwrap_or(0);
    let picked = tauri::async_runtime::spawn_blocking(move || {
        let kind = Some(("Anchor Watch theme".to_string(), "json".to_string()));
        save_dialog(owner, "Export theme", &format!("{suggested}.json"), kind, None)
    })
    .await
        .map_err(|e| e.to_string())??;
    let Some(path) = picked else {
        return Ok(None);
    };
    std::fs::write(&path, json).map_err(|e| format!("Could not save the theme there: {e}"))?;
    Ok(Some(path.display().to_string()))
}

/// Windows' Save dialog in front of `owner`, starting at the file name `suggested`. None
/// if cancelled. `kind`: what the file is called in the dialog and its extension, which a
/// name typed without one gets. `first`: the folder it opens in the first time; after
/// that Windows opens it where the last file was saved. On a thread of its own: the
/// dialog needs a single-threaded COM apartment.
pub fn save_dialog(
    owner: isize,
    title: &str,
    suggested: &str,
    kind: Option<(String, String)>,
    first: Option<PathBuf>,
) -> Result<Option<PathBuf>, String> {
    use windows::Win32::Foundation::{ERROR_CANCELLED, HWND};
    use windows::Win32::System::Com::{
        CLSCTX_INPROC_SERVER, COINIT_APARTMENTTHREADED, COINIT_DISABLE_OLE1DDE, CoCreateInstance,
        CoInitializeEx, CoTaskMemFree, CoUninitialize,
    };
    use windows::Win32::UI::Shell::Common::COMDLG_FILTERSPEC;
    use windows::Win32::UI::Shell::{
        FOS_FORCEFILESYSTEM, FOS_OVERWRITEPROMPT, FileSaveDialog, IFileSaveDialog, IShellItem,
        SHCreateItemFromParsingName, SIGDN_FILESYSPATH,
    };
    use windows::core::{HRESULT, HSTRING, PCWSTR};

    let title = title.to_string();
    let suggested = suggested.to_string();
    std::thread::spawn(move || unsafe {
        let com = CoInitializeEx(None, COINIT_APARTMENTTHREADED | COINIT_DISABLE_OLE1DDE).is_ok();
        let result = (|| -> windows::core::Result<Option<PathBuf>> {
            let dialog: IFileSaveDialog =
                CoCreateInstance(&FileSaveDialog, None, CLSCTX_INPROC_SERVER)?;
            if let Some((name, ext)) = &kind {
                let name = HSTRING::from(name.as_str());
                let spec = HSTRING::from(format!("*.{ext}"));
                dialog.SetFileTypes(&[COMDLG_FILTERSPEC {
                    pszName: PCWSTR(name.as_ptr()),
                    pszSpec: PCWSTR(spec.as_ptr()),
                }])?;
                dialog.SetDefaultExtension(&HSTRING::from(ext.as_str()))?;
            }
            // A folder that cannot be named to Windows: it opens where it would anyway.
            if let Some(folder) = first.as_ref().and_then(|f| f.to_str())
                && let Ok(item) =
                    SHCreateItemFromParsingName::<_, _, IShellItem>(&HSTRING::from(folder), None)
            {
                dialog.SetDefaultFolder(&item)?;
            }
            dialog.SetTitle(&HSTRING::from(title.as_str()))?;
            dialog.SetFileName(&HSTRING::from(suggested.as_str()))?;
            dialog.SetOptions(dialog.GetOptions()? | FOS_OVERWRITEPROMPT | FOS_FORCEFILESYSTEM)?;
            let owner = (owner != 0).then_some(HWND(owner as *mut _));
            match dialog.Show(owner) {
                Ok(()) => {}
                Err(e) if e.code() == HRESULT::from_win32(ERROR_CANCELLED.0) => return Ok(None),
                Err(e) => return Err(e),
            }
            let name = dialog.GetResult()?.GetDisplayName(SIGDN_FILESYSPATH)?;
            let path = name.to_string();
            CoTaskMemFree(Some(name.0 as *const _));
            // A path that is not text cannot be written to by name: an error, not a
            // quiet "cancelled".
            path.map(|p| Some(PathBuf::from(p)))
                .map_err(|_| windows::core::Error::from(windows::Win32::Foundation::E_FAIL))
        })();
        if com {
            CoUninitialize();
        }
        result.map_err(|e| format!("The Save dialog failed: {e}"))
    })
    .join()
    .unwrap_or_else(|_| Err("The Save dialog failed.".into()))
}

/// The fonts installed on this PC, by name, in alphabetical order: what the theme's
/// font is chosen from.
#[tauri::command]
pub fn system_fonts() -> Vec<String> {
    use windows::Win32::Foundation::LPARAM;
    use windows::Win32::Graphics::Gdi::{
        DEFAULT_CHARSET, EnumFontFamiliesExW, GetDC, LOGFONTW, ReleaseDC, TEXTMETRICW,
    };

    unsafe extern "system" fn each(
        font: *const LOGFONTW,
        _: *const TEXTMETRICW,
        _: u32,
        names: LPARAM,
    ) -> i32 {
        let names = unsafe { &mut *(names.0 as *mut Vec<String>) };
        let face = unsafe { (*font).lfFaceName };
        let len = face.iter().position(|&c| c == 0).unwrap_or(face.len());
        let name = String::from_utf16_lossy(&face[..len]);
        // A name with @ before it is the same font turned for vertical writing.
        if !name.is_empty() && !name.starts_with('@') {
            names.push(name);
        }
        1
    }

    let mut names: Vec<String> = Vec::new();
    unsafe {
        let screen = GetDC(None);
        let any = LOGFONTW {
            lfCharSet: DEFAULT_CHARSET,
            ..Default::default()
        };
        EnumFontFamiliesExW(
            screen,
            &any,
            Some(each),
            LPARAM(&mut names as *mut Vec<String> as isize),
            0,
        );
        ReleaseDC(None, screen);
    }
    names.sort_by_key(|n| n.to_lowercase());
    names.dedup();
    names
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn names_are_made_safe_for_files() {
        assert_eq!(clean_name("  Rosé   Pine: dawn/../x  "), "Rosé Pine dawnx");
        assert_eq!(clean_name("..\\..\\evil"), "evil");
        assert_eq!(clean_name("///"), "");
        assert_eq!(clean_name("NUL"), "");
        assert_eq!(clean_name(" com1 "), "");
        assert_eq!(clean_name("Null"), "Null");
        assert!(clean_name(&"a".repeat(100)).len() <= MAX_NAME_BYTES);
    }

    #[test]
    fn a_theme_is_a_json_object_of_a_sensible_size() {
        assert!(checked(r##"{"vars":{"--c-base":"#000000"}}"##).is_ok());
        assert!(checked("[1]").is_err());
        assert!(checked("not json").is_err());
        assert!(checked(&format!("{{\"a\":\"{}\"}}", "x".repeat(MAX_BYTES))).is_err());
    }

    #[test]
    fn the_fonts_of_this_pc_are_listed() {
        let fonts = system_fonts();
        assert!(fonts.iter().any(|f| f == "Segoe UI"), "{} fonts", fonts.len());
        assert!(fonts.iter().all(|f| !f.starts_with('@')));
        assert!(fonts.windows(2).all(|w| w[0] != w[1]));
    }

    #[test]
    fn saved_themes_are_listed_by_name() {
        let dir = std::env::temp_dir().join(format!("aw-themes-test-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).unwrap();
        std::fs::write(dir.join("beta.json"), "{}").unwrap();
        std::fs::write(dir.join("Alpha.JSON"), "{}").unwrap();
        std::fs::write(dir.join("notes.txt"), "x").unwrap();
        std::fs::write(dir.join("bad;name.json"), "{}").unwrap();
        assert_eq!(names(&dir), ["Alpha", "beta"]);
        std::fs::remove_dir_all(&dir).unwrap();
    }
}
