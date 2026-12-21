// Release builds open no console window. Console handles that a parent such
// as ssh.exe passes to the askpass helper still work for its reply.
#![cfg_attr(
    all(not(debug_assertions), target_os = "windows"),
    windows_subsystem = "windows"
)]

fn main() {
    // ssh runs this binary as SSH_ASKPASS, as it does `vela`.
    if std::env::args_os()
        .nth(1)
        .is_some_and(|arg| arg == "askpass")
        || std::env::var_os(vela_core::askpass::MODE_ENV).is_some()
    {
        std::process::exit(vela_core::askpass::client_main());
    }
    vela_rune::run();
}
