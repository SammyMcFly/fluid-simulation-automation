/// Automation of the execution of the fluid solver.
///
/// The intended use case is to take a measurement for each parameter
/// combination of a series: the runner patches the solver's parameter file
/// for every combination, runs the solver on it, and collects the
/// measurement `.csv` outputs in one destination folder. The measurement
/// file, the parameter file, and the scene file are copied to the
/// destination folder so that a series can be traced and re-run
/// afterwards.
use clap::Parser;
use std::collections::HashMap;
use std::io::{BufRead, BufReader};
use std::path::{Path, PathBuf};
use std::process::{Command, Stdio};

use indicatif::style::ProgressStyle;
use indicatif::{MultiProgress, ProgressBar};
use toml::Value;
use tracing::level_filters::LevelFilter;
use tracing_subscriber::FmtSubscriber;

use config::MeasurementConfig;

mod config;
mod file_operations;
mod solver_config;

/// Program to automatically execute a series of fluid simulations
/// for a predefined series of 'measurements'.
#[derive(Parser, Debug)]
#[command(version, about, long_about = None)]
struct Args {
    /// Path to the measurement configuration file
    measurement_file: String,
    /// Exit the solver whenever a measurement is finished and continue with next measurement
    #[arg(short, long)]
    exit: bool,
    /// Delete measurement .csv files that would be overwritten by this run
    #[arg(long)]
    force: bool,
    /// Log severity level (Options: TRACE, DEBUG, INFO, WARN, ERROR, OFF)
    #[arg(short, long, default_value_t=String::from("INFO"))]
    log: String,
}

/// Init logging
fn init_logging(args: &Args) {
    let severity_level = match &args.log[..] {
        "TRACE" => LevelFilter::TRACE,
        "DEBUG" => LevelFilter::DEBUG,
        "INFO" => LevelFilter::INFO,
        "WARN" => LevelFilter::WARN,
        "ERROR" => LevelFilter::ERROR,
        _ => LevelFilter::OFF,
    };
    let subscriber = FmtSubscriber::builder()
        .with_max_level(severity_level)
        .with_writer(std::io::stdout)
        .with_line_number(true)
        // .with_ansi(false)
        // .pretty()
        .finish();
    // .with(debug_log);
    tracing::subscriber::set_global_default(subscriber).expect("Failed to set subscriber");
}

fn main() -> std::process::ExitCode {
    if let Err(error) = run() {
        // print the error message, not its Debug representation
        eprintln!("Error: {error}");
        return std::process::ExitCode::FAILURE;
    }
    std::process::ExitCode::SUCCESS
}

fn run() -> Result<(), Box<dyn std::error::Error>> {
    // parse args
    let args = Args::parse();

    init_logging(&args);

    // Parse measurement config file
    let measurement_config = MeasurementConfig::parse_from_file(&args.measurement_file)?;
    // combine parameters
    let measurement_series = measurement_config.get_measurement_series()?;
    let destination_folder =
        PathBuf::from(&measurement_config.general.measurement_destination_file_path);

    // Fail fast on missing inputs before any simulation is started.
    check_exists("solver executable", &measurement_config.general.executable)?;
    check_exists("config file", &measurement_config.general.config_file)?;
    check_exists("scene file", &measurement_config.general.scene_file)?;
    if !measurement_config.general.state_file.is_empty() {
        check_exists("state file", &measurement_config.general.state_file)?;
    }

    // Read the solver parameter file once; every combination is patched
    // into a fresh copy of this content.
    let base_content = std::fs::read_to_string(&measurement_config.general.config_file)?;

    // Fail fast: every swept parameter must exist in the solver parameter
    // file, and none may be swept twice.
    let mut swept_keys: Vec<String> = measurement_series
        .iter()
        .flat_map(|combination| combination.keys().cloned())
        .collect();
    swept_keys.sort();
    swept_keys.dedup();
    solver_config::validate(&base_content, &swept_keys)?;

    // Resolve the measurement file of every combination, and fail fast on
    // existing files (unless --force deletes them first).
    let combinations_with_path: Vec<(HashMap<String, Value>, PathBuf)> = measurement_series
        .into_iter()
        .map(|combination| {
            let file_name = combination_file_name(&combination);
            (combination, destination_folder.join(file_name))
        })
        .collect();
    handle_existing_measurement_files(&combinations_with_path, args.force)?;

    // Handling file paths
    let temp_file_path = file_operations::get_temporary_config_file_path(
        &measurement_config.general.config_file,
        &measurement_config.general.measurement_destination_file_path,
    );

    // Create the destination folder and copy measurement file, parameter
    // file, and scene file into it for traceability.
    file_operations::create_folder_if_missing(
        &measurement_config.general.measurement_destination_file_path,
    )?;
    for file in [
        &args.measurement_file,
        &measurement_config.general.config_file,
        &measurement_config.general.scene_file,
    ] {
        file_operations::copy_file_to_folder(
            file,
            &measurement_config.general.measurement_destination_file_path,
        )?;
    }

    if args.exit {
        println!("The solver window closes automatically whenever a measurement is finished.");
    } else {
        println!("Close the solver window to proceed with the next measurement, whenever a measurement is finished.");
    }

    // init progress bar (for optimum performance remove bar)
    let multi_p_bar = MultiProgress::new();
    let bar_style = ProgressStyle::with_template(
        "[{elapsed_precise}]{wide_bar:.cyan/blue} {pos}/{len} measurements [{eta_precise}]\n{msg}",
    )
    .unwrap();
    let bar = multi_p_bar.add(ProgressBar::new(combinations_with_path.len() as u64));
    bar.set_style(bar_style.clone());

    for (combination, measurement_file_path) in combinations_with_path {
        let mut sorted: Vec<_> = combination.iter().collect();
        sorted.sort_by_key(|(key, _)| *key);
        bar.println("Measuring parameter combination:");
        for (key, value) in &sorted {
            bar.println(format!("{}: {}", key, value));
        }

        // Patch the combination into the solver parameter file content and
        // write it as the temporary config file of this run.
        let patched_content = solver_config::patch(&base_content, &combination)?;
        std::fs::write(&temp_file_path, patched_content)?;

        // call the fluid solver
        let mut cmd = Command::new(measurement_config.general.executable.clone());
        cmd.arg(temp_file_path.clone())
            .arg("--scene")
            .arg(&measurement_config.general.scene_file)
            .arg("-m")
            .arg(&measurement_file_path)
            .arg("-s")
            .arg(measurement_config.general.start_time.to_string())
            .arg("-f")
            .arg(measurement_config.general.finish_time.to_string())
            .arg("-r"); // start playback immediately
        if !measurement_config.general.state_file.is_empty() {
            cmd.arg("--state")
                .arg(measurement_config.general.state_file.clone());
        }
        if args.exit {
            cmd.arg("-e"); // exit the solver when the measurement is finished
        }
        let mut child = cmd
            .arg("-l")
            .arg("INFO")
            .stdout(Stdio::piped())
            .spawn()
            .expect("Failed to execute command");

        let stdout = child.stdout.take().unwrap();
        let reader = BufReader::new(stdout);

        // print solver output above the progress bar
        let bar_clone = bar.clone();
        let handle = std::thread::spawn(move || {
            for line in reader.lines() {
                let line = line.unwrap();
                bar_clone.println(line);
            }
        });

        // finish measurement
        handle.join().unwrap();
        let _status = child.wait().expect("Failed to wait for child");

        // increase progress
        bar.inc(1);
    }
    bar.finish_with_message("All measurements done!");

    // remove temporary file
    if temp_file_path.as_path().exists() && temp_file_path.as_path().is_file() {
        std::fs::remove_file(temp_file_path)?;
    }

    Ok(())
}

/// File name of the measurement of one parameter combination: the sorted
/// `key_value` pairs joined with underscores.
fn combination_file_name(combination: &HashMap<String, Value>) -> String {
    let mut sorted: Vec<_> = combination.iter().collect();
    sorted.sort_by_key(|(key, _)| *key);
    let stem = sorted
        .iter()
        .map(|(key, value)| format!("{}_{}", key, value_in_file_name(value)))
        .collect::<Vec<_>>()
        .join("_");
    format!("{}.csv", stem)
}

/// `toml::Value` renders strings quoted, but file names should not contain
/// quotes: strings are used verbatim.
fn value_in_file_name(value: &Value) -> String {
    match value {
        Value::String(string) => string.clone(),
        other => other.to_string(),
    }
}

/// Existing measurement files are never replaced silently: without
/// `--force` they abort the run, with `--force` they are deleted up front.
fn handle_existing_measurement_files(
    combinations_with_path: &[(HashMap<String, Value>, PathBuf)],
    force: bool,
) -> Result<(), Box<dyn std::error::Error>> {
    let existing: Vec<&Path> = combinations_with_path
        .iter()
        .map(|(_, path)| path.as_path())
        .filter(|path| path.exists())
        .collect();
    if existing.is_empty() {
        return Ok(());
    }
    if !force {
        let list = existing
            .iter()
            .map(|path| format!("  {}", path.display()))
            .collect::<Vec<_>>()
            .join("\n");
        return Err(format!(
            "the measurement file(s) of this parameter series already exist:\n{list}\n\
             Re-run with --force to delete them and measure again."
        )
        .into());
    }
    for path in existing {
        println!(
            "--force: deleting existing measurement file '{}'",
            path.display()
        );
        std::fs::remove_file(path)?;
    }
    Ok(())
}

/// Abort with a clear message when a configured file does not exist.
fn check_exists(description: &str, path: &str) -> Result<(), Box<dyn std::error::Error>> {
    if !Path::new(path).exists() {
        return Err(format!("the {description} '{path}' does not exist").into());
    }
    Ok(())
}
