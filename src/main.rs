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

use config::{MeasurementConfig, SCENE_FILE_KEY};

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
    if !measurement_config.general.scene_file.is_empty() {
        check_exists("scene file", &measurement_config.general.scene_file)?;
    }
    if !measurement_config.general.state_file.is_empty() {
        check_exists("state file", &measurement_config.general.state_file)?;
    }
    // Fail fast on the scene files of the special `scene_file` sweep.
    for combination in &measurement_series {
        if let Some(scene_value) = combination.get(SCENE_FILE_KEY) {
            let Some(scene_file) = scene_value.as_str() else {
                return Err(format!(
                    "every entry of the '{SCENE_FILE_KEY}' parameter series must be a scene \
                     file path"
                )
                .into());
            };
            check_exists("swept scene file", scene_file)?;
        }
    }
    // Fail fast: every combination needs a scene — either its swept
    // `scene_file` entry or the general one.
    if measurement_config.general.scene_file.is_empty()
        && measurement_series
            .iter()
            .any(|combination| combination.get(SCENE_FILE_KEY).is_none())
    {
        return Err(String::from(
            "no scene configured: a measurement file needs a non-empty general.scene_file, \
             or a scene_file parameter series covering all combinations",
        )
        .into());
    }

    // Read the solver parameter file once; every combination is patched
    // into a fresh copy of this content.
    let base_content = std::fs::read_to_string(&measurement_config.general.config_file)?;

    // Fail fast: every swept parameter must exist in the solver parameter
    // file, and none may be swept twice. The special `scene_file` series
    // selects the scene file instead of patching the parameter file.
    let mut swept_keys: Vec<String> = measurement_series
        .iter()
        .flat_map(|combination| combination.keys().cloned())
        .filter(|key| key != SCENE_FILE_KEY)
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
    // file, and every scene file involved in this series into it for
    // traceability.
    file_operations::create_folder_if_missing(
        &measurement_config.general.measurement_destination_file_path,
    )?;
    for file in [
        &args.measurement_file,
        &measurement_config.general.config_file,
    ] {
        file_operations::copy_file_to_folder(
            file,
            &measurement_config.general.measurement_destination_file_path,
        )?;
    }
    for scene_file in all_scene_files(
        &combinations_with_path,
        &measurement_config.general.scene_file,
    ) {
        file_operations::copy_file_to_folder(
            &scene_file,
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

        // The scene of this combination: its swept `scene_file` entry, or
        // the general one.
        let scene_file = combination
            .get(SCENE_FILE_KEY)
            .and_then(Value::as_str)
            .map(String::from)
            .unwrap_or_else(|| measurement_config.general.scene_file.clone());

        // Patch the combination into the solver parameter file content and
        // write it as the temporary config file of this run. The special
        // `scene_file` entry selects the scene of this run; it is not part
        // of the parameter file.
        let parameter_combination: HashMap<String, Value> = combination
            .iter()
            .filter(|(key, _)| *key != SCENE_FILE_KEY)
            .map(|(key, value)| (key.clone(), value.clone()))
            .collect();
        let patched_content = solver_config::patch(&base_content, &parameter_combination)?;
        std::fs::write(&temp_file_path, patched_content)?;

        // call the fluid solver
        let mut cmd = Command::new(measurement_config.general.executable.clone());
        cmd.arg(temp_file_path.clone())
            .arg("--scene")
            .arg(&scene_file)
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
        .map(|(key, value)| format!("{}_{}", key, value_in_file_name(key, value)))
        .collect::<Vec<_>>()
        .join("_");
    format!("{}.csv", stem)
}

/// How a swept value contributes to the measurement file name:
/// strings are used verbatim (`toml::Value` would render them quoted),
/// scene files contribute only their stem, and tables render as compact
/// `key_value` paths so structural values (e.g. `Sequential { ... }`
/// scheme variants) stay readable and unique.
fn value_in_file_name(key: &str, value: &Value) -> String {
    if key == SCENE_FILE_KEY
        && let Some(scene_file) = value.as_str()
    {
        return Path::new(scene_file)
            .file_stem()
            .map(|stem| stem.to_string_lossy().into_owned())
            .unwrap_or_else(|| scene_file.to_string());
    }
    render_value_in_file_name(value)
}

fn render_value_in_file_name(value: &Value) -> String {
    match value {
        Value::String(string) => string.clone(),
        Value::Table(table) => table
            .iter()
            .map(|(key, value)| format!("{key}_{}", render_value_in_file_name(value)))
            .collect::<Vec<_>>()
            .join("-"),
        Value::Array(elements) => elements
            .iter()
            .map(render_value_in_file_name)
            .collect::<Vec<_>>()
            .join("-"),
        other => other.to_string(),
    }
}

/// Every scene file that a run of this series will use: the swept
/// `scene_file` entries (deduplicated) plus the general scene file if
/// present.
fn all_scene_files(
    combinations_with_path: &[(HashMap<String, Value>, PathBuf)],
    general_scene_file: &str,
) -> std::collections::BTreeSet<String> {
    let mut scene_files: std::collections::BTreeSet<String> = combinations_with_path
        .iter()
        .filter_map(|(combination, _)| combination.get(SCENE_FILE_KEY))
        .filter_map(Value::as_str)
        .map(String::from)
        .collect();
    if !general_scene_file.is_empty() {
        scene_files.insert(String::from(general_scene_file));
    }
    scene_files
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

#[cfg(test)]
mod tests {
    use super::*;

    fn combination(entries: &[(&str, Value)]) -> HashMap<String, Value> {
        entries
            .iter()
            .map(|(key, value)| ((*key).to_string(), value.clone()))
            .collect()
    }

    #[test]
    fn file_name_uses_strings_verbatim() {
        let combination = combination(&[("time_increment", Value::Float(0.006))]);
        assert_eq!(
            combination_file_name(&combination),
            "time_increment_0.006.csv"
        );
    }

    #[test]
    fn file_name_uses_only_the_scene_file_stem() {
        let combination = combination(&[(
            SCENE_FILE_KEY,
            Value::from("measurements/../../scenes/box_z10.toml"),
        )]);
        assert_eq!(
            combination_file_name(&combination),
            "scene_file_box_z10.csv"
        );
    }

    #[test]
    fn file_name_renders_tables_compactly() {
        // The value of a structural sweep entry, as in the measurement file:
        // { Sequential = { fluid_solver = "IISPH", ... } }
        let sequential = Value::Table(
            toml::from_str::<toml::Table>(
                "[Sequential]
fluid_solver = \"IISPH\"
boundary_contact_solver = \"BoundaryContactLcpSolver\"",
            )
            .unwrap(),
        );
        let combination = combination(&[("procedures.acceleration_scheme", sequential)]);
        // inner keys render in lexicographic order (deterministic naming
        // regardless of the key order in the measurement file)
        assert_eq!(
            combination_file_name(&combination),
            "procedures.acceleration_scheme_\
             Sequential_boundary_contact_solver_BoundaryContactLcpSolver-\
             fluid_solver_IISPH.csv"
        );
    }

    #[test]
    fn scene_files_come_from_sweep_and_general_entry() {
        let combination_a = combination(&[(
            SCENE_FILE_KEY,
            Value::from("/mnt/measurements/001/scenes/a.toml"),
        )]);
        let combination_b = combination(&[(
            SCENE_FILE_KEY,
            Value::from("/mnt/measurements/001/scenes/b.toml"),
        )]);
        let plain = combination(&[("time_increment", Value::Float(0.006))]);
        let combinations_with_path = vec![
            (combination_a, PathBuf::from("a.csv")),
            (combination_b, PathBuf::from("b.csv")),
            (plain, PathBuf::from("c.csv")),
        ];
        let scene_files = all_scene_files(&combinations_with_path, "general/scene.toml");
        assert_eq!(
            scene_files,
            [
                String::from("general/scene.toml"),
                String::from("/mnt/measurements/001/scenes/a.toml"),
                String::from("/mnt/measurements/001/scenes/b.toml"),
            ]
            .into_iter()
            .collect()
        );
    }
}
