# Rusty Measurement Runner

An automation tool for executing parametric measurement series with [`sci-phi`](https://github.com/SammyMcFly/fluid-simulation).

## Overview

`rusty_measurement_runner` automates the execution of `sci-phi` across a predefined set of simulation parameter combinations. It reads a measurement configuration file, either generates all parameter permutations or zips all parameter lists, and runs the solver for each combination — collecting `.csv` measurement outputs into a destination folder.

This is useful for:

- Parameter sweeps (e.g. varying viscosity, particle spacing, time step size)
- Solver comparisons (varying `pressure_lcp_solver` or `contact_solver` in `[procedures]`)
- Generating reproducible measurement series for analysis
- Batch simulation runs without manual intervention

## How It Works

1. Parse measurement config (.toml)
2. Zip parameters or compute cartesian product of parameter combinations
3. For each combination:
   - Patch the solver parameter file with the current parameters
     - plain keys (`relaxation_factor`) patch into the `[parameters]` table
     - dotted keys (`procedures.pressure_lcp_solver`) patch into any table of the file
   - Write a temporary parameter file
   - Spawn `sci-phi` as a subprocess with the patched file and the scene file
   - Stream solver output to terminal
   - Collect `.csv` measurement results
4. Clean up temporary files

### Output Structure

```
measurement_destination_folder/
├── measurement.toml                    # Copy of the measurement config
├── params.toml                         # Copy of the original parameter file
├── scene.toml                          # Copy of the scene file
├── paramA_val1_paramB_val1.csv         # Measurement for combination 1
├── paramA_val1_paramB_val2.csv         # Measurement for combination 2
├── paramA_val2_paramB_val1.csv         # Measurement for combination 3
└── ...
```

Output file names are generated from the swept keys and values (sorted lexicographically), e.g. `procedures.pressure_lcp_solver_NncgClamp_relaxation_factor_0.5.csv`. String values are used verbatim, other values use their TOML representation.

## Usage

```bash
cargo run --release -p rusty_measurement_runner -- [OPTIONS] <MEASUREMENT_FILE>
```

### Arguments

| Argument | Description |
|----------|-------------|
| `measurement_file` | Path to the measurement configuration file |

### Options

| Option | Short | Description |
|--------|-------|-------------|
| `--exit` | `-e` | Automatically exit each solver run when the measurement is finished and proceed to the next |
| `--force` | | Delete measurement `.csv` files that this run would produce before the run starts |
| `--log <LEVEL>` | `-l` | Log severity: `TRACE`, `DEBUG`, `INFO`, `WARN`, `ERROR`, `OFF` (default: `INFO`) |

### Examples

```bash
# Run a full measurement series with auto-exit
cargo run --release -p rusty_measurement_runner -- measurements.toml --exit

# Re-run a measurement series with adjusted parameters
cargo run --release -p rusty_measurement_runner -- measurements.toml --exit --force

# Run interactively (manually close each solver window to proceed)
cargo run --release -p rusty_measurement_runner -- measurements.toml

# With debug logging
cargo run --release -p rusty_measurement_runner -- measurements.toml --exit --log DEBUG
```

## Measurement Configuration

The measurement configuration file defines:

- **General settings** — paths, time range, executable location
- **Parameter series** — which parameters to vary and their values

### Configuration Fields

| Section | Field | Description |
|---------|-------|-------------|
| `general` | `config_file` | Path to the base solver parameter file (`.toml`) |
| `general` | `scene_file` | Path to the scene file, passed to the solver via `--scene` |
| `general` | `executable` | Absolute path to the `sci-phi` binary |
| `general` | `measurement_destination_file_path` | Output folder for results |
| `general` | `start_time` | Simulation time at which measurement begins |
| `general` | `finish_time` | Simulation time at which measurement ends |
| `general` | `state_file` | (Optional) Path to a saved state file to resume from |
| `operation` | `type` | How to combine the parameter series: `Zip` or `Cartesian` |
| `parameters` | `<param_name>` | List of values to sweep, resolved as described below |

### Path Resolution

Every path field except `executable` may be relative: it is then resolved against the folder that contains the measurement file, so a measurement folder (with its config files) can be moved or copied without editing the measurement file. `executable` is used exactly as written — point it at an absolute path of the solver binary. An empty `state_file` means "no state file".

### Sweep Keys

A sweep key names the parameter in the solver parameter file that receives the value:

- **Plain keys** (`time_increment = [...]`) are shorthand for the `[parameters]` table of the solver parameter file.
- **Keys under `[parameters.<table>]`** (e.g. `[parameters.procedures] pressure_lcp_solver = [...]`) are dotted paths from the document root: every segment but the last must be an existing table, the last must be an existing key. This sweeps any table of the parameter file, e.g. the scheme selection in `[procedures]`.

Every swept key must already exist in the solver parameter file — the runner never introduces new keys, so typos surface as errors instead of silently doing nothing.

### Scene Sweeps

The special sweep key `scene_file` under `[parameters]` does not patch the solver parameter file: its list holds scene files, and every combination receives its entry via `--scene` instead of the general `scene_file`. Use it to sweep over scene variants (e.g. a geometry series) within one measurement folder.

```toml
[parameters]
time_increment = [0.003]
scene_file = ["scenes/box_z10.toml", "scenes/box_z15.toml"]
```

- Relative scene paths resolve against the folder of the measurement file.
- `general.scene_file` may be empty when the `scene_file` series covers every combination; otherwise it is the fallback.
- All scene files of the series are copied to the destination folder for traceability.
- The measurement CSV names use the file stem only, e.g. `scene_file_box_z10_time_increment_0.003.csv`.

### Example Configuration

```toml
# This file lives in a measurement folder. All relative paths are
# resolved against that folder.
[general]
config_file = "params.toml"                                  # relative to the measurement folder
scene_file = "scene.toml"                                   # relative to the measurement folder
executable = "/path/to/fluid-simulation/target/release/sci-phi" # absolute
measurement_destination_file_path = "measurements"           # relative to the measurement folder
start_time = 0.0
finish_time = 5.0
state_file = ""

[operation]
type = "Cartesian" # Zip, Cartesian

[parameters]
fluid_viscosity = [0.1, 0.2]

[parameters.procedures]
pressure_lcp_solver = ["NncgClamp", "ProjectedJacobi"] # swept as procedures.pressure_lcp_solver
```

The configuration above sweeps the cartesian product: 2 `fluid_viscosity` values × 2 solvers = **4 simulation runs**, one for each combination.

For `[operation] type = "Zip"`, all parameter series must have the same length: the i-th measument uses the i-th entry of every list.

## Behavior

- **Parameter validation** — before the first simulation starts, the runner verifies that every swept key exists in the solver parameter file and that no two keys patch the same parameter. Scene files of a `scene_file` sweep are validated like inputs. Missing inputs (solver executable, parameter file, scene file, state file) abort the run with a clear message.
- **Config preservation** — the whole solver parameter file round-trips: everything except the swept keys is written unchanged. The measurement file, the parameter file, and the scene file are copied to the destination folder for reproducibility. Comments and the layout of the patched temporary file are not preserved (TOML round-trip); the pristine copies in the destination folder stay untouched.
- **Overwrite protection** — existing measurement `.csv` files abort the run; `--force` deletes them up front.
- **Temporary files** — a temporary patched parameter file is written into the destination folder and removed after all measurements complete; a leftover of an aborted run is removed at startup.
- **Progress tracking** — a progress bar (`indicatif`) shows overall completion status and estimated time remaining.
- **Solver output** — stdout from each `sci-phi` invocation is streamed above the progress bar.

## Relationship to sci-phi

This tool is a **companion program** — it does not contain simulation logic itself. It orchestrates multiple runs of [`sci-phi`](https://github.com/SammyMcFly/fluid-simulation) by:

1. Patching the solver parameter file for each combination
2. Passing appropriate CLI flags (`--scene`, `-m`, `-s`, `-f`, `-r`, `-e`, `--state`)
3. Collecting the resulting `.csv` measurement files in one location

### Workflow Integration

This tool is the first step in the measurement pipeline:

```
rusty_measurement_runner
        │
        ▼
sci-phi ──► .csv measurement files ──► rusty_plotter ──► plots (.png / .svg)
```

1. **`rusty_measurement_runner`** automates parameter sweeps → patched configs and solver runs
2. **`sci-phi`** runs the simulations and records measurements to `.csv` (each row echoes the full solver configuration, including string provenance like the selected LCP solver)
3. **`rusty_plotter`** reads the `.csv` folder → generates comparison plots

## Dependencies

| Crate | Purpose |
|-------|---------|
| `clap` | CLI argument parsing |
| `toml` | Parameter file parsing and patching |
| `serde` | Deriving the measurement config structs |
| `itertools` | Cartesian product of parameter series |
| `tracing` / `tracing-subscriber` | Structured logging |
| `indicatif` | Progress bar display |
| `std::process::Command` | Subprocess management for solver invocation |
