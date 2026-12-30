//! Interactive `keldstone new --wizard` prompts.

use std::io::{BufRead, IsTerminal, Write};

use crate::Template;
use crate::battery::{self, Battery};

pub(crate) struct Answers {
    pub name: String,
    pub template: Template,
    pub batteries: Vec<Battery>,
}

fn require_terminal() -> Result<(), String> {
    if std::io::stdin().is_terminal() {
        Ok(())
    } else {
        Err(
            "`keldstone new --wizard` requires an interactive terminal; pass the project name, `--template`, and `--with` flags instead"
                .to_owned(),
        )
    }
}

fn ask(input: &mut impl BufRead, prompt: &str, default: Option<&str>) -> Result<String, String> {
    loop {
        match default {
            Some(default) if !default.is_empty() => print!("{prompt} [{default}]: "),
            _ => print!("{prompt}: "),
        }
        std::io::stdout()
            .flush()
            .map_err(|error| format!("cannot write prompt: {error}"))?;
        let mut line = String::new();
        let read = input
            .read_line(&mut line)
            .map_err(|error| format!("cannot read wizard input: {error}"))?;
        if read == 0 {
            return Err("wizard input ended before a value was entered".to_owned());
        }
        let answer = line.trim();
        if !answer.is_empty() {
            return Ok(answer.to_owned());
        }
        if let Some(default) = default {
            return Ok(default.to_owned());
        }
        eprintln!("A value is required.");
    }
}

fn parse_batteries(input: &str, template: &str) -> Result<Vec<Battery>, String> {
    let mut batteries = Vec::new();
    for name in input.split(',') {
        let name = name.trim();
        if name.is_empty() {
            continue;
        }
        let battery = Battery::parse(name)?;
        if !battery::supports(template, battery) {
            return Err(format!(
                "battery `{name}` is not supported by the `{template}` template"
            ));
        }
        batteries.push(battery);
    }
    let batteries = battery::expand(&batteries);
    for battery in &batteries {
        if !battery::supports(template, *battery) {
            return Err(format!(
                "battery `{}` (required by this selection) is not supported by the `{template}` template",
                battery.as_str()
            ));
        }
    }
    Ok(batteries)
}

pub(crate) fn run(
    initial_name: &str,
    initial_template: Template,
    initial_batteries: &[Battery],
) -> Result<Answers, String> {
    require_terminal()?;
    let stdin = std::io::stdin();
    let mut input = stdin.lock();

    let name_default = (!initial_name.is_empty()).then_some(initial_name);
    let name = ask(&mut input, "Project name", name_default)?;

    let template_default = initial_template.name();
    let template = loop {
        let answer = ask(
            &mut input,
            "Template (api, web, full, stack, fullstack)",
            Some(template_default),
        )?;
        match Template::parse(&answer) {
            Ok(template) => break template,
            Err(error) => eprintln!("{error}"),
        }
    };

    let supported = battery::supported_for(template.name());
    eprintln!(
        "Compatible batteries: {}",
        battery::battery_list(&supported)
    );
    let default_batteries = if initial_batteries
        .iter()
        .all(|battery| battery::supports(template.name(), *battery))
    {
        battery::battery_list(initial_batteries)
    } else {
        String::new()
    };
    let batteries = loop {
        let answer = ask(
            &mut input,
            "Batteries (comma-separated, empty for none)",
            Some(&default_batteries),
        )?;
        match parse_batteries(&answer, template.name()) {
            Ok(batteries) => break batteries,
            Err(error) => eprintln!("{error}"),
        }
    };
    Ok(Answers {
        name,
        template,
        batteries,
    })
}
