// Prevents additional console window on Windows in release, DO NOT REMOVE!!
#![cfg_attr(not(debug_assertions), windows_subsystem = "windows")]

fn main() {
    // on Windows a sandboxed command of a try is started through this
    // program, as the command line starts its own through itself: that
    // start runs the command and opens no window
    if let Some(code) = ibexx::sandbox::Sandbox::launched() {
        std::process::exit(code);
    }
    ibexx_app_lib::run();
}
