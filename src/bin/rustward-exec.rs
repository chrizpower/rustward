use std::process::ExitCode;

fn main() -> ExitCode {
    let mut arguments = std::env::args_os().skip(1).peekable();
    if arguments.len() == 1
        && arguments
            .next_if(|argument| argument == "--version")
            .is_some()
    {
        println!("rustward-exec {}", rustward::VERSION);
        return ExitCode::SUCCESS;
    }

    #[cfg(target_os = "linux")]
    {
        match rustward::launcher::execute(arguments) {
            Err(rustward::supervision::Error::Credential) => {
                eprintln!("Rustward could not prepare the required credential.")
            }
            _ => eprintln!("Rustward could not start the command."),
        }
    }
    #[cfg(not(target_os = "linux"))]
    eprintln!("Rustward task execution requires Linux.");
    ExitCode::FAILURE
}
