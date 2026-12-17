use itertools::Itertools;
use serde::Deserialize;
use std::collections::HashMap;
use std::path::Path;

/// Special sweep key of the `[parameters]` section: it does not patch the
/// solver parameter file but selects the scene file of a combination. Its
/// list holds scene file paths (relative paths resolve against the folder
/// of the measurement file), one per measured scene.
pub const SCENE_FILE_KEY: &str = "scene_file";

/// Configuration of one measurement series (see README.md for a documented
/// example).
#[derive(Debug, Deserialize)]
pub struct MeasurementConfig {
    pub general: General,
    pub operation: Operation,
    /// The parameter series to sweep: a table of parameter keys, each
    /// mapped to the list of values that should be measured. Nested
    /// tables are flattened into dotted keys: `[parameters.procedures]
    /// pressure_lcp_solver = [...]` sweeps the key
    /// `procedures.pressure_lcp_solver` of the solver parameter file.
    pub parameters: toml::Value,
}

#[derive(Debug, Deserialize)]
pub struct General {
    pub executable: String,
    /// Path to the solver parameter file that is patched for each
    /// combination.
    pub config_file: String,
    /// Path to the scene file, passed to the solver via `--scene`.
    pub scene_file: String,
    pub state_file: String,
    pub measurement_destination_file_path: String,
    pub start_time: f64,
    pub finish_time: f64,
}

#[derive(Debug, Deserialize)]
#[serde(tag = "type", content = "parameters")]
pub enum Operation {
    /// Pair the parameter series element-wise: the i-th measument uses the
    /// i-th entry of every list (all lists must have the same length).
    Zip,
    /// Measure the cartesian product of all parameter series.
    Cartesian,
}

impl MeasurementConfig {
    pub fn parse_from_file(file_path: &str) -> Result<Self, Box<dyn std::error::Error>> {
        // Read file into a string
        let content_string = match std::fs::read_to_string(file_path) {
            Ok(content) => content,
            Err(e) => panic!("Could not read measurement file: {}", e),
        };
        // Parse
        let mut measurement_config: Self = toml::from_str(&content_string)?;
        measurement_config.rebase_relative_paths(file_path);
        measurement_config.rebase_scene_file_series(file_path);
        Ok(measurement_config)
    }

    /// Resolve relative input and output paths against the folder of the
    /// measurement file itself, so that a measurement folder can be moved
    /// (or copied into another measurement tree) without breaking its
    /// measurement file. The `executable` path is not rebased: it points
    /// outside the measurement folder and stays as written.
    fn rebase_relative_paths(&mut self, own_file_path: &str) {
        let Some(base_folder) = Path::new(own_file_path).parent() else {
            return;
        };
        if base_folder.as_os_str().is_empty() {
            // A bare measurement file name: keep relative paths relative to
            // the current working directory.
            return;
        }
        self.general.config_file = rebase_relative(&self.general.config_file, base_folder);
        self.general.scene_file = rebase_relative(&self.general.scene_file, base_folder);
        self.general.state_file = rebase_relative(&self.general.state_file, base_folder);
        self.general.measurement_destination_file_path =
            rebase_relative(&self.general.measurement_destination_file_path, base_folder);
    }

    /// Resolve relative paths of the special [`SCENE_FILE_KEY`] sweep series
    /// against the folder of the measurement file.
    fn rebase_scene_file_series(&mut self, own_file_path: &str) {
        let Some(base_folder) = Path::new(own_file_path).parent() else {
            return;
        };
        if base_folder.as_os_str().is_empty() {
            // A bare measurement file name: keep relative paths relative to
            // the current working directory.
            return;
        }
        let Some(table) = self.parameters.as_table_mut() else {
            return;
        };
        let Some(toml::Value::Array(scene_files)) = table.get_mut(SCENE_FILE_KEY) else {
            return;
        };
        for scene_file in scene_files {
            if let toml::Value::String(path) = scene_file
                && !path.is_empty()
                && !Path::new(path.as_str()).is_absolute()
            {
                *path = base_folder
                    .join(path.as_str())
                    .to_string_lossy()
                    .into_owned();
            }
        }
    }

    /// The parameter series of the measurement file as `(dotted key, list
    /// of values)` pairs. The toml crate stores tables in lexicographic
    /// key order, so the order of the pairs is deterministic.
    fn parameter_series(&self) -> Result<Vec<(String, Vec<toml::Value>)>, String> {
        let mut series = Vec::new();
        flatten_parameter_series(&self.parameters, "", &mut series)?;
        if series.is_empty() {
            return Err(String::from(
                "no parameter series defined: [parameters] of the measurement file must \
                 list at least one parameter",
            ));
        }
        Ok(series)
    }

    /// The list of parameter combinations to measure.
    pub fn get_measurement_series(&self) -> Result<Vec<HashMap<String, toml::Value>>, String> {
        let series = self.parameter_series()?;
        match self.operation {
            Operation::Zip => {
                let lengths = series
                    .iter()
                    .map(|(key, values)| format!("{key}: {}", values.len()))
                    .collect::<Vec<_>>()
                    .join(", ");
                if series
                    .iter()
                    .any(|(_, values)| values.len() != series[0].1.len())
                {
                    return Err(format!(
                        "the operation 'Zip' pairs the parameter series element-wise, so \
                         all of them must have the same length (got {lengths})"
                    ));
                }
                let mut combinations = Vec::with_capacity(series[0].1.len());
                for i in 0..series[0].1.len() {
                    combinations.push(
                        series
                            .iter()
                            .map(|(key, values)| (key.clone(), values[i].clone()))
                            .collect(),
                    );
                }
                Ok(combinations)
            }
            Operation::Cartesian => {
                let keys = series
                    .iter()
                    .map(|(key, _)| key.clone())
                    .collect::<Vec<_>>();
                // Get a Vec of the value lists of each key
                let lists = series
                    .into_iter()
                    .map(|(_, values)| values)
                    .collect::<Vec<_>>();
                let mut combinations = Vec::new();
                for combination in lists.into_iter().multi_cartesian_product() {
                    combinations.push(keys.iter().cloned().zip(combination).collect());
                }
                Ok(combinations)
            }
        }
    }
}

/// Flatten the `[parameters]` section of the measurement file into
/// `(dotted key, value list)` pairs: nested tables are prefixed to their
/// keys, so `[parameters.procedures] pressure_lcp_solver = [...]` becomes
/// the key `procedures.pressure_lcp_solver`.
fn flatten_parameter_series(
    section: &toml::Value,
    prefix: &str,
    series: &mut Vec<(String, Vec<toml::Value>)>,
) -> Result<(), String> {
    let section_name = if prefix.is_empty() {
        String::from("[parameters]")
    } else {
        format!("'{prefix}'")
    };
    let Some(table) = section.as_table() else {
        return Err(format!(
            "{section_name} of the measurement file must be a table of parameter \
             lists, not a plain value"
        ));
    };
    for (key, value) in table {
        let path = if prefix.is_empty() {
            key.clone()
        } else {
            format!("{}.{}", prefix, key)
        };
        match value {
            toml::Value::Array(values) => {
                if values.is_empty() {
                    return Err(format!(
                        "the parameter series '{path}' of the measurement file is empty"
                    ));
                }
                series.push((path, values.clone()));
            }
            toml::Value::Table(_) => flatten_parameter_series(value, &path, series)?,
            _ => {
                return Err(format!(
                    "the parameter series '{path}' of the measurement file must be a \
                     list of values"
                ));
            }
        }
    }
    Ok(())
}

/// Join a relative `path` onto `base_folder`; absolute paths and empty
/// fields (an empty `state_file` means "no state file") are returned
/// unchanged.
fn rebase_relative(path: &str, base_folder: &Path) -> String {
    if path.is_empty() || Path::new(path).is_absolute() {
        return String::from(path);
    }
    base_folder.join(path).to_string_lossy().into_owned()
}

#[cfg(test)]
mod tests {
    use super::*;

    fn config_with_paths(
        config_file: &str,
        scene_file: &str,
        state_file: &str,
        destination: &str,
    ) -> MeasurementConfig {
        MeasurementConfig {
            general: General {
                executable: "/absolute/path/to/sci-phi".to_string(),
                config_file: config_file.to_string(),
                scene_file: scene_file.to_string(),
                state_file: state_file.to_string(),
                measurement_destination_file_path: destination.to_string(),
                start_time: 0.0,
                finish_time: 1.0,
            },
            operation: Operation::Zip,
            parameters: toml::from_str("stiffness = [1.0]").unwrap(),
        }
    }

    #[test]
    fn relative_paths_rebase_against_the_measurement_file_folder() {
        let mut config =
            config_with_paths("params.toml", "scene.toml", "state.bin", "measurements");
        config.rebase_relative_paths("/mnt/measurements/001-topic/measurement.toml");
        assert_eq!(
            config.general.config_file,
            "/mnt/measurements/001-topic/params.toml"
        );
        assert_eq!(
            config.general.scene_file,
            "/mnt/measurements/001-topic/scene.toml"
        );
        assert_eq!(
            config.general.state_file,
            "/mnt/measurements/001-topic/state.bin"
        );
        assert_eq!(
            config.general.measurement_destination_file_path,
            "/mnt/measurements/001-topic/measurements"
        );
    }

    #[test]
    fn absolute_paths_stay_unchanged() {
        let before = config_with_paths(
            "/absolute/params.toml",
            "/absolute/scene.toml",
            "/absolute/state.bin",
            "/absolute/destination",
        );
        let mut config = config_with_paths(
            "/absolute/params.toml",
            "/absolute/scene.toml",
            "/absolute/state.bin",
            "/absolute/destination",
        );
        config.rebase_relative_paths("/any/folder/measurement.toml");
        assert_eq!(config.general.config_file, before.general.config_file);
        assert_eq!(config.general.scene_file, before.general.scene_file);
        assert_eq!(config.general.state_file, before.general.state_file);
        assert_eq!(
            config.general.measurement_destination_file_path,
            before.general.measurement_destination_file_path
        );
    }

    #[test]
    fn empty_state_file_stays_empty() {
        let mut config = config_with_paths("params.toml", "scene.toml", "", "measurements");
        config.rebase_relative_paths("/mnt/measurements/001-topic/measurement.toml");
        assert_eq!(config.general.state_file, "");
        // the other fields are still rebased
        assert_eq!(
            config.general.config_file,
            "/mnt/measurements/001-topic/params.toml"
        );
    }

    #[test]
    fn bare_measurement_file_name_keeps_cwd_relative_paths() {
        let mut config = config_with_paths("params.toml", "scene.toml", "", "measurements");
        config.rebase_relative_paths("measurement.toml");
        assert_eq!(config.general.config_file, "params.toml");
        assert_eq!(
            config.general.measurement_destination_file_path,
            "measurements"
        );
    }

    #[test]
    fn scene_file_series_rebases_relative_paths() {
        let mut config = config_with_paths("params.toml", "scene.toml", "", "measurements");
        config.parameters =
            toml::from_str("scene_file = [\"scenes/scene_a.toml\", \"/absolute/scene_b.toml\"]")
                .unwrap();
        config.rebase_scene_file_series("/mnt/measurements/001-topic/measurement.toml");
        let scene_files = config
            .parameters
            .get(SCENE_FILE_KEY)
            .and_then(|v| v.as_array())
            .unwrap();
        assert_eq!(
            scene_files[0].as_str(),
            Some("/mnt/measurements/001-topic/scenes/scene_a.toml")
        );
        // absolute paths stay as they are
        assert_eq!(scene_files[1].as_str(), Some("/absolute/scene_b.toml"));
    }

    #[test]
    fn scene_file_series_without_the_special_key_is_untouched() {
        let mut config = config_with_paths("params.toml", "scene.toml", "", "measurements");
        config.parameters = toml::from_str("stiffness = [1.0]").unwrap();
        config.rebase_scene_file_series("/mnt/measurements/001-topic/measurement.toml");
        assert!(config.parameters.get("stiffness").is_some());
        assert!(config.parameters.get(SCENE_FILE_KEY).is_none());
    }
}
