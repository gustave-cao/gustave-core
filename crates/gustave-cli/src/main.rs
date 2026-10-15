//! `gustave` — command-line access to every Gustave operation (ADR-0009).

fn main() -> std::process::ExitCode {
    gustave_cli::main_with(gustave_cli::Toolkit::default())
}
