use std::process;

fn main() {
    #[cfg(unix)]
    forge_cli::install_termination_forwarding();
    let exit_code = forge_cli::run(std::env::args_os().skip(1).collect());
    process::exit(exit_code);
}
