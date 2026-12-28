// SPDX-License-Identifier: MIT
//! LBF Shot — screenshots with annotation, pinning and OCR. Resident in the tray.
#![windows_subsystem = "windows"]

mod capture;
mod gui;
mod ocr;
mod overlay;
mod pin;
mod scroll;

use lbf_core::{AppPaths, CommonSettings, ToolInfo, settings as cfg, single_instance};

pub const TOOL: ToolInfo = ToolInfo { id: "shot", name: "LBF Shot", version: env!("CARGO_PKG_VERSION") };
pub const WINDOW_CLASS: &str = "LBF.Shot.Main";
pub const MSG_OCR_DONE: u32 = lbf_ui::WM_TOOL + 10;
pub const MSG_SCROLL_DONE: u32 = lbf_ui::WM_TOOL + 11;
const FTL: &[(&str, &str)] = &[("en", include_str!("../i18n/en/lbfshot.ftl")), ("fa", include_str!("../i18n/fa/lbfshot.ftl"))];

fn main() {
    let args: Vec<String> = std::env::args().skip(1).collect();
    let paths = AppPaths::new(TOOL.id);
    let mut common: CommonSettings = cfg::load(&paths.common_file);
    if let Ok(l) = std::env::var("LBF_LANG") {
        common.language = Some(l);
    }
    match std::env::var("LBF_THEME").as_deref() {
        Ok("dark") => common.theme = lbf_core::ThemePref::Dark,
        Ok("light") => common.theme = lbf_core::ThemePref::Light,
        _ => {}
    }
    lbf_i18n::init(FTL, common.language.as_deref());
    lbf_core::crash::install(TOOL, &paths);
    let instance = single_instance::SingleInstance::acquire(TOOL.id);
    if !instance.is_primary() {
        let fwd = if args.is_empty() { vec!["--region".to_string()] } else { args };
        single_instance::forward_to_primary(WINDOW_CLASS, &fwd);
        return;
    }
    let _com = lbf_win::com::ComGuard::sta();
    lbf_ui::init(common.theme);
    gui::run(paths, args);
}
