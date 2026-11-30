//! Which graphics card Windows starts Anchor Watch on, on a PC that has more than one (a
//! laptop with a card built into its processor and a faster one beside it): Windows' own
//! "graphics performance preference" for this program, the one Settings › System ›
//! Display › Graphics settings shows.
//!
//! Windows keeps it under the user's own registry key, by the program's path, as text
//! (`GpuPreference=2;`, beside whatever else it keeps there for the program), and reads
//! it when the program starts: a change takes effect the next time the app is started.
//! It is one choice for the whole program, so calls and the Studio share it. The card the
//! app is started on is the one that captures, converts and (unless an encoder on
//! another is picked) encodes; Desktop Duplication also works best from the card
//! Windows has put the program on.
//!
//! "Let Windows decide" keeps nothing: the entry is taken out again.

use serde::{Deserialize, Serialize};
use windows::Win32::Foundation::ERROR_SUCCESS;
use windows::Win32::System::Registry::{
    HKEY_CURRENT_USER, REG_SZ, RRF_RT_REG_SZ, RegDeleteKeyValueW, RegGetValueW, RegSetKeyValueW,
};
use windows::core::{PCWSTR, w};

const KEY: PCWSTR = w!("Software\\Microsoft\\DirectX\\UserGpuPreferences");
const NAME: &str = "GpuPreference";

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub enum Preference {
    /// Windows decides.
    Auto,
    /// The card that takes the least power.
    Saving,
    /// The fastest card.
    Performance,
}

/// What the page shows.
#[derive(Debug, Clone, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct View {
    preference: Preference,
    /// It is not what the app was started with: it takes effect at the next start.
    pending: bool,
    /// How many graphics cards this PC has; with one, every choice is that one.
    cards: usize,
    /// The card each choice stands for, by name, where Windows says.
    saving_card: Option<String>,
    performance_card: Option<String>,
}

/// The choice Windows was keeping when the app started.
static AT_START: std::sync::OnceLock<Preference> = std::sync::OnceLock::new();

/// Notes what the app was started with; called once at start.
pub fn init() {
    let _ = AT_START.set(read());
}

/// The choice in what Windows keeps for a program (`GpuPreference=1;` and so on).
fn parse(kept: &str) -> Preference {
    let number = kept.split(';').find_map(|part| {
        let (name, value) = part.split_once('=')?;
        name.trim().eq_ignore_ascii_case(NAME).then(|| value.trim().to_string())
    });
    match number.as_deref() {
        Some("1") => Preference::Saving,
        Some("2") => Preference::Performance,
        _ => Preference::Auto,
    }
}

/// What Windows is to keep for the program once the choice is `preference`: whatever
/// else it kept stays. None: nothing is left to keep.
fn with(kept: &str, preference: Preference) -> Option<String> {
    let mut parts: Vec<String> = kept
        .split(';')
        .map(str::trim)
        .filter(|part| !part.is_empty() && !part.split('=').next().is_some_and(|name| name.trim().eq_ignore_ascii_case(NAME)))
        .map(str::to_string)
        .collect();
    match preference {
        Preference::Auto => {}
        Preference::Saving => parts.push(format!("{NAME}=1")),
        Preference::Performance => parts.push(format!("{NAME}=2")),
    }
    (!parts.is_empty()).then(|| parts.iter().map(|part| format!("{part};")).collect())
}

/// This program's path, as Windows names its entry.
fn program() -> Result<Vec<u16>, String> {
    let path = std::env::current_exe().map_err(|e| format!("The app could not find its own file: {e}"))?;
    Ok(path.to_string_lossy().encode_utf16().chain([0]).collect())
}

/// What Windows keeps for this program; empty when it keeps nothing.
fn kept() -> String {
    let Ok(name) = program() else {
        return String::new();
    };
    let mut text = [0u16; 512];
    let mut bytes = (text.len() * 2) as u32;
    let read = unsafe { RegGetValueW(HKEY_CURRENT_USER, KEY, PCWSTR(name.as_ptr()), RRF_RT_REG_SZ, None, Some(text.as_mut_ptr().cast()), Some(&mut bytes)) };
    if read != ERROR_SUCCESS {
        return String::new();
    }
    let units = (bytes as usize / 2).min(text.len());
    String::from_utf16_lossy(&text[..units]).trim_end_matches('\0').to_string()
}

fn read() -> Preference {
    parse(&kept())
}

fn view() -> View {
    let preference = read();
    let (saving_card, performance_card) = aw_capture::gpu::cards_by_preference();
    View {
        preference,
        pending: AT_START.get().is_some_and(|at| *at != preference),
        cards: aw_capture::gpu::adapters().map(|cards| cards.len()).unwrap_or(0),
        saving_card,
        performance_card,
    }
}

#[tauri::command]
pub fn gpu_preference() -> View {
    view()
}

/// Has Windows keep the choice for this program, from its next start on.
#[tauri::command]
pub fn set_gpu_preference(preference: Preference) -> Result<View, String> {
    let name = program()?;
    let done = match with(&kept(), preference) {
        Some(text) => {
            let wide: Vec<u16> = text.encode_utf16().chain([0]).collect();
            unsafe { RegSetKeyValueW(HKEY_CURRENT_USER, KEY, PCWSTR(name.as_ptr()), REG_SZ.0, Some(wide.as_ptr().cast()), (wide.len() * 2) as u32) }
        }
        // Nothing to keep: the entry goes. One that was never there is as good as gone.
        None => {
            let _ = unsafe { RegDeleteKeyValueW(HKEY_CURRENT_USER, KEY, PCWSTR(name.as_ptr())) };
            ERROR_SUCCESS
        }
    };
    if done != ERROR_SUCCESS {
        return Err(format!("Windows would not keep the choice ({}).", done.0));
    }
    Ok(view())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_choice_is_read_from_among_whatever_else_windows_keeps() {
        assert_eq!(parse(""), Preference::Auto);
        assert_eq!(parse("GpuPreference=0;"), Preference::Auto);
        assert_eq!(parse("GpuPreference=1;"), Preference::Saving);
        assert_eq!(parse("SwapEffectUpgradeEnable=1;GpuPreference=2;"), Preference::Performance);
        assert_eq!(parse("gpupreference = 2 ;"), Preference::Performance);
        assert_eq!(parse("GpuPreference=7;"), Preference::Auto);
    }

    #[test]
    fn a_change_keeps_the_rest_and_no_choice_keeps_nothing() {
        assert_eq!(with("", Preference::Performance).as_deref(), Some("GpuPreference=2;"));
        assert_eq!(with("GpuPreference=2;", Preference::Saving).as_deref(), Some("GpuPreference=1;"));
        assert_eq!(with("GpuPreference=2;", Preference::Auto), None);
        assert_eq!(with("", Preference::Auto), None);
        assert_eq!(
            with("SwapEffectUpgradeEnable=1;GpuPreference=1;", Preference::Performance).as_deref(),
            Some("SwapEffectUpgradeEnable=1;GpuPreference=2;")
        );
        assert_eq!(with("SwapEffectUpgradeEnable=1;GpuPreference=1;", Preference::Auto).as_deref(), Some("SwapEffectUpgradeEnable=1;"));
        // Back again reads as it was set.
        assert_eq!(parse(&with("AutoHDREnable=1;", Preference::Saving).unwrap()), Preference::Saving);
    }
}
