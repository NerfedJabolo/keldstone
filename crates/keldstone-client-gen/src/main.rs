//! Command-line interface for `keldstone-client-gen`.

use std::fs;
use std::io::{self, Read, Write};
use std::path::Path;
use std::process::ExitCode;

use keldstone_client_gen::{GenerationOptions, Language};

const USAGE: &str = "usage: keldstone-client-gen --input <path> [--output-path <path>] [--language <rust|python>] [--check] [--skip-unsupported]

Reads a Keldstone contract manifest v6 or OpenAPI 3.1 JSON document and writes a
self-contained Rust or Python 3 client module.

Options:
  --input <path>         Input JSON file; use `-` to read stdin
  --output-path <path>   Output source file; use `-` or omit to write stdout
  --language <name>      Output language: rust (default) or python
  --check                Fail if the output file is missing or would change
  --skip-unsupported     Skip unsupported operations/routes instead of failing the document
  -h, --help             Show this help
  -V, --version          Show the generator version

The default Rust module targets keldstone-http-client. The Python target is a
standalone Python 3 module that uses only the standard library.

Only buffered JSON operations are generated. Multipart, forms, streaming,
WebSockets, cookies, and server generation are not supported. With
--skip-unsupported, supported operations are still generated and the number of
skipped unsupported operations is reported to stderr. Without it, unsupported
constructs fail generation (the default).";

#[derive(Debug)]
enum CliError {
    Usage(String),
    Failure(String),
}

impl CliError {
    fn failure(message: impl Into<String>) -> Self {
        Self::Failure(message.into())
    }
}

enum Action {
    Help,
    Version,
    Generate {
        input: String,
        output_path: Option<String>,
        language: Language,
        check: bool,
        skip_unsupported: bool,
    },
}

struct ParsedArgs {
    input: Option<String>,
    output_path: Option<String>,
    language: Option<Language>,
    check: bool,
    skip_unsupported: bool,
    help: bool,
    version: bool,
}

fn main() -> ExitCode {
    match run(std::env::args().skip(1).collect()) {
        Ok(code) => code,
        Err(CliError::Usage(message)) => {
            eprintln!("keldstone-client-gen: {message}");
            eprintln!();
            eprintln!("{USAGE}");
            ExitCode::from(2)
        }
        Err(CliError::Failure(message)) => {
            eprintln!("keldstone-client-gen: {message}");
            ExitCode::from(1)
        }
    }
}

fn run(args: Vec<String>) -> Result<ExitCode, CliError> {
    match parse_args(&args)? {
        Action::Help => {
            println!("{USAGE}");
            Ok(ExitCode::SUCCESS)
        }
        Action::Version => {
            println!("keldstone-client-gen {}", env!("CARGO_PKG_VERSION"));
            Ok(ExitCode::SUCCESS)
        }
        Action::Generate {
            input,
            output_path,
            language,
            check,
            skip_unsupported,
        } => generate(
            &input,
            output_path.as_deref(),
            language,
            check,
            skip_unsupported,
        ),
    }
}

fn parse_args(args: &[String]) -> Result<Action, CliError> {
    let mut parsed = ParsedArgs {
        input: None,
        output_path: None,
        language: None,
        check: false,
        skip_unsupported: false,
        help: false,
        version: false,
    };
    let mut positional = Vec::new();
    let mut index = 0;
    while index < args.len() {
        let argument = &args[index];
        if let Some(value) = argument.strip_prefix("--input=") {
            set_once(&mut parsed.input, "--input", value)?;
        } else if let Some(value) = argument.strip_prefix("--output-path=") {
            set_once(&mut parsed.output_path, "--output-path", value)?;
        } else if let Some(value) = argument.strip_prefix("--language=") {
            set_language(&mut parsed.language, value)?;
        } else {
            match argument.as_str() {
                "--input" => {
                    index += 1;
                    let value = args
                        .get(index)
                        .ok_or_else(|| CliError::Usage("`--input` needs a value".to_owned()))?;
                    set_once(&mut parsed.input, "--input", value)?;
                }
                "--output-path" => {
                    index += 1;
                    let value = args.get(index).ok_or_else(|| {
                        CliError::Usage("`--output-path` needs a value".to_owned())
                    })?;
                    set_once(&mut parsed.output_path, "--output-path", value)?;
                }
                "--language" => {
                    index += 1;
                    let value = args
                        .get(index)
                        .ok_or_else(|| CliError::Usage("`--language` needs a value".to_owned()))?;
                    set_language(&mut parsed.language, value)?;
                }
                "--check" => parsed.check = true,
                "--skip-unsupported" => parsed.skip_unsupported = true,
                "-h" | "--help" => parsed.help = true,
                "-V" | "--version" => parsed.version = true,
                "--" => {
                    positional.extend(args[index + 1..].iter().cloned());
                    break;
                }
                value if value.starts_with('-') && value != "-" => {
                    return Err(CliError::Usage(format!("unexpected option `{value}`")));
                }
                value => positional.push(value.to_owned()),
            }
        }
        index += 1;
    }
    if parsed.help {
        return Ok(Action::Help);
    }
    if parsed.version {
        return Ok(Action::Version);
    }
    if parsed.input.is_none() && !positional.is_empty() {
        parsed.input = Some(positional.remove(0));
    }
    if parsed.output_path.is_none() && !positional.is_empty() {
        parsed.output_path = Some(positional.remove(0));
    }
    if !positional.is_empty() {
        return Err(CliError::Usage(format!(
            "unexpected positional argument `{}`",
            positional[0]
        )));
    }
    let input = parsed
        .input
        .ok_or_else(|| CliError::Usage("missing required `--input <path>`".to_owned()))?;
    if parsed.check && parsed.output_path.is_none() {
        return Err(CliError::Usage(
            "`--check` requires `--output-path <path>`".to_owned(),
        ));
    }
    if parsed.check && parsed.output_path.as_deref() == Some("-") {
        return Err(CliError::Usage(
            "`--check` cannot be used when the output is stdout".to_owned(),
        ));
    }
    Ok(Action::Generate {
        input,
        output_path: parsed.output_path,
        language: parsed.language.unwrap_or(Language::Rust),
        check: parsed.check,
        skip_unsupported: parsed.skip_unsupported,
    })
}

fn set_once(target: &mut Option<String>, flag: &str, value: &str) -> Result<(), CliError> {
    if target.is_some() {
        return Err(CliError::Usage(format!(
            "`{flag}` may only be provided once"
        )));
    }
    *target = Some(value.to_owned());
    Ok(())
}

fn set_language(target: &mut Option<Language>, value: &str) -> Result<(), CliError> {
    if target.is_some() {
        return Err(CliError::Usage(
            "`--language` may only be provided once".to_owned(),
        ));
    }
    let language = Language::parse(value).ok_or_else(|| {
        CliError::Usage(format!(
            "unsupported language `{value}`; expected `rust` or `python`"
        ))
    })?;
    *target = Some(language);
    Ok(())
}

fn generate(
    input: &str,
    output_path: Option<&str>,
    language: Language,
    check: bool,
    skip_unsupported: bool,
) -> Result<ExitCode, CliError> {
    let input_json = if input == "-" {
        let mut buffer = String::new();
        io::stdin()
            .read_to_string(&mut buffer)
            .map_err(|error| CliError::failure(format!("cannot read stdin: {error}")))?;
        buffer
    } else {
        fs::read_to_string(input)
            .map_err(|error| CliError::failure(format!("cannot read input `{input}`: {error}")))?
    };
    let generated = keldstone_client_gen::generate_client_with_language_and_options(
        &input_json,
        language,
        GenerationOptions { skip_unsupported },
    )
    .map_err(|error| CliError::failure(error.to_string()))?;
    let skipped = generated.skipped_operation_count();
    if skipped > 0 {
        eprintln!(
            "keldstone-client-gen: skipped {skipped} unsupported operation{}",
            if skipped == 1 { "" } else { "s" }
        );
    }
    let source = generated.source();

    if check {
        let output = output_path.ok_or_else(|| {
            CliError::Usage("`--check` requires `--output-path <path>`".to_owned())
        })?;
        return check_output(Path::new(output), source);
    }

    match output_path {
        None | Some("-") => {
            let mut stdout = io::stdout().lock();
            stdout
                .write_all(source.as_bytes())
                .map_err(|error| CliError::failure(format!("cannot write stdout: {error}")))?;
            stdout
                .flush()
                .map_err(|error| CliError::failure(format!("cannot flush stdout: {error}")))?;
        }
        Some(output) => {
            let output = Path::new(output);
            write_output(output, source)?;
        }
    }
    Ok(ExitCode::SUCCESS)
}

fn check_output(output: &Path, source: &str) -> Result<ExitCode, CliError> {
    let existing = match fs::read(output) {
        Ok(existing) => existing,
        Err(error) if error.kind() == io::ErrorKind::NotFound => {
            eprintln!(
                "keldstone-client-gen: generated client is missing at `{}`",
                output.display()
            );
            return Ok(ExitCode::from(1));
        }
        Err(error) => {
            return Err(CliError::failure(format!(
                "cannot read output `{}`: {error}",
                output.display()
            )));
        }
    };
    if existing != source.as_bytes() {
        eprintln!(
            "keldstone-client-gen: generated client is out of date at `{}`",
            output.display()
        );
        return Ok(ExitCode::from(1));
    }
    eprintln!(
        "keldstone-client-gen: generated client is up to date at `{}`",
        output.display()
    );
    Ok(ExitCode::SUCCESS)
}

fn write_output(output: &Path, source: &str) -> Result<(), CliError> {
    if let Some(parent) = output.parent()
        && !parent.as_os_str().is_empty()
    {
        fs::create_dir_all(parent).map_err(|error| {
            CliError::failure(format!(
                "cannot create output directory `{}`: {error}",
                parent.display()
            ))
        })?;
    }
    fs::write(output, source).map_err(|error| {
        CliError::failure(format!("cannot write `{}`: {error}", output.display()))
    })?;
    eprintln!("keldstone-client-gen: wrote `{}`", output.display());
    Ok(())
}
