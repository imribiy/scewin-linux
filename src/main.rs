use std::process::ExitCode;

fn main() -> ExitCode {
    let mut args = Vec::new();
    for raw in std::env::args_os().skip(1) {
        match raw.into_string() {
            Ok(s) => args.push(s),
            Err(invalid) => {
                eprintln!(
                    "Error: CLI argument is not valid UTF-8: {:?}",
                    invalid.to_string_lossy()
                );
                return ExitCode::from(1);
            }
        }
    }

    match scewin_linux::cli::run(args) {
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
