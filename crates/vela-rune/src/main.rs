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
    // Agents run `vela mcp` over stdio, and people manage registrations with it.
    if std::env::args_os().nth(1).is_some_and(|arg| arg == "mcp") {
        std::process::exit(vela_mcp::cli::main(std::env::args_os().skip(2)));
    }
    // A previous update may have left the replaced vela.exe beside this one.
    vela_core::updater::remove_previous_binary();
    vela_rune::heap::limit_free_memory();
    vela_rune::run();
}
