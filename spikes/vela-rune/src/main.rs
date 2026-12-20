fn main() {
    // As vela-app's main: OpenSSH runs this executable as its askpass helper.
    if std::env::args_os()
        .nth(1)
        .is_some_and(|arg| arg == "askpass")
        || std::env::var_os(vela_core::askpass::MODE_ENV).is_some()
    {
        std::process::exit(vela_core::askpass::client_main());
    }
    vela_rune::run();
}
