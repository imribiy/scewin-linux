use std::process::ExitCode;

fn main() -> ExitCode {
    match scewin_linux::cli::run(std::env::args().skip(1)) {
        Ok(output) => {
            print!("{}", output);
            ExitCode::SUCCESS
        }
        Err(err) => {
            eprintln!("Error: {}", err);
            ExitCode::from(1)
        }
    }
}
