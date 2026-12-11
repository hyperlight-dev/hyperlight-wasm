/*
Copyright 2024 The Hyperlight Authors.

Licensed under the Apache License, Version 2.0 (the "License");
you may not use this file except in compliance with the License.
You may obtain a copy of the License at

    http://www.apache.org/licenses/LICENSE-2.0

Unless required by applicable law or agreed to in writing, software
distributed under the License is distributed on an "AS IS" BASIS,
WITHOUT WARRANTIES OR CONDITIONS OF ANY KIND, either express or implied.
See the License for the specific language governing permissions and
limitations under the License.
*/

use std::fmt::Display;
use std::fs;
use std::path::{Path, PathBuf};

use clap::{Parser, Subcommand, ValueEnum};
use object::read::elf::ElfFile64;
use object::{Architecture, Endianness, FileFlags, Object};

#[derive(Clone, Copy, Debug, Eq, PartialEq, ValueEnum)]
enum WasmtimeVersion {
    Lts,
    Latest,
}
impl Display for WasmtimeVersion {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            WasmtimeVersion::Lts => write!(f, "LTS"),
            WasmtimeVersion::Latest => write!(f, "latest"),
        }
    }
}
impl WasmtimeVersion {
    fn dependency_version(self) -> &'static str {
        match self {
            WasmtimeVersion::Lts => std::env!("WASMTIME_LTS_VERSION"),
            WasmtimeVersion::Latest => std::env!("WASMTIME_LATEST_VERSION"),
        }
    }
}
enum WasmtimeVersioned<Lts, Latest> {
    Lts(Lts),
    Latest(Latest),
}
macro_rules! wvt {
    ($t:ident) => {
        type $t = WasmtimeVersioned<wasmtime_lts::$t, wasmtime::$t>;
    };
}
wvt!(Config);
impl Config {
    fn new(wv: WasmtimeVersion) -> Config {
        match wv {
            WasmtimeVersion::Lts => WasmtimeVersioned::Lts(wasmtime_lts::Config::new()),
            WasmtimeVersion::Latest => WasmtimeVersioned::Latest(wasmtime::Config::new()),
        }
    }
}

macro_rules! wv {
    (@impl [] [$($acc:tt)*] $v:ident, $($_:tt)*) => {
        match &mut $v {
            $($acc)*
        }
    };
    (@impl [nonexhaustive] [$($acc:tt)*] $v:ident, $($x:tt)*) => {
        wv!(@impl [] [$($acc)* _ => {}] $v, $($x)*)
    };
    (@impl [$variant:ident $module:ident $($scope:tt)*] [$($acc:tt)*] $v:ident, $($x:tt)*) => {
        wv!(@impl [$($scope)*] [$($acc)*
          WasmtimeVersioned::$variant($v) => {
              #[allow(unused)]
              use $module as w;
              $($x)*
          },
        ] $v, $($x)*)
    };
    (@scoped [$($scope:tt)*], $v:ident . $($x:tt)*) => {
        wv!(@impl [$($scope)*] [] $v, $v.$($x)*;)
    };
    (@scoped [$($scope:tt)*], $v:ident, $($x:tt)*) => {
        wv!(@impl [$($scope)*] [] $v, $($x)*)
    };
    (latest, $($x:tt)*) => {
        wv!(@scoped [Latest wasmtime nonexhaustive], $($x)*)
    };
    ($($x:tt)*) => {
        wv!(@scoped [Lts wasmtime_lts Latest wasmtime], $($x)*)
    };
}
macro_rules! wvwv {
    ($v:ident, $($x:tt)*) => {
        match $v {
            WasmtimeVersioned::Lts($v) => {
                #[allow(unused)]
                use wasmtime_lts as w;
                WasmtimeVersioned::Lts($($x)*)
            }
            WasmtimeVersioned::Latest($v) => {
                #[allow(unused)]
                use wasmtime as w;
                WasmtimeVersioned::Latest($($x)*)
            }
        }
    }
}

#[derive(Copy, Clone, Debug)]
enum SupportedTarget {
    X86_64UnknownHyperlight,
    AArch64UnknownHyperlight,
    WasmtimePulley64,
}
impl SupportedTarget {
    fn wasmtime_target(self) -> String {
        match self {
            SupportedTarget::X86_64UnknownHyperlight => "x86_64-unknown-hyperlight".to_string(),
            SupportedTarget::AArch64UnknownHyperlight => "aarch64-unknown-hyperlight".to_string(),
            SupportedTarget::WasmtimePulley64 => "pulley64".to_string(),
        }
    }
    fn apply_wasmtime_config(self, mut config: &mut Config) {
        wv!(config.target(&self.wasmtime_target()).unwrap());
        if let SupportedTarget::X86_64UnknownHyperlight = self {
            // Enable x86_float_abi_ok only for the latest Wasmtime version.
            // Safety:
            // - If using the new upstream x86_64-unknown-hyperlight
            //   targets, they are hard float already
            // - Otherwise, we use cargo-hyperlight to build the
            //   guest, which sets the Rust target to be compiled with
            //   the hard-float ABI manually via `-Zbuild-std` and a
            //   custom target JSON configuration See
            //   https://github.com/bytecodealliance/wasmtime/pull/11553
            unsafe {
                wv!(latest, config.x86_float_abi_ok(true));
            }
        }
    }
}
impl Display for SupportedTarget {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        write!(f, "{}", self.wasmtime_target())
    }
}

#[derive(Clone, Copy, Parser)]
struct TargetSelection {
    /// Pre-compile for the pulley64 target
    #[arg(long)]
    pulley: bool,
}

impl From<TargetSelection> for SupportedTarget {
    fn from(ts: TargetSelection) -> SupportedTarget {
        if ts.pulley {
            Self::WasmtimePulley64
        } else {
            #[cfg(target_arch = "x86_64")]
            let target = Self::X86_64UnknownHyperlight;
            #[cfg(target_arch = "aarch64")]
            let target = Self::AArch64UnknownHyperlight;
            target
        }
    }
}

#[derive(Parser)]
#[command(name = "hyperlight-wasm-aot")]
#[command(version = env!("CARGO_PKG_VERSION"))]
#[command(about = "Precompile WebAssembly modules and components for hyperlight-wasm")]
struct Cli {
    #[command(subcommand)]
    command: Commands,
}

#[derive(Subcommand)]
enum Commands {
    /// Precompile a WebAssembly module or component for Wasmtime
    Compile {
        /// The input WebAssembly file
        input: String,

        /// The output file path (defaults to input with .aot extension)
        output: Option<String>,

        /// Compile a component rather than a module
        #[arg(long)]
        component: bool,

        /// Precompile with debug and disable optimizations
        #[arg(long)]
        debug: bool,

        /// Disable address map and native unwind info for smaller binaries
        #[arg(long)]
        minimal: bool,

        #[command(flatten)]
        target_selection: TargetSelection,

        /// Wasmtime version used for precompilation
        #[arg(long, value_enum, default_value = "lts")]
        wasmtime_version: WasmtimeVersion,

        /// Enable component-model async, for runtimes built with the `component_model_async`
        /// feature. Needs `--wasmtime-version latest`.
        #[arg(long, requires = "component")]
        component_model_async: bool,
    },

    /// Check which Wasmtime version was used to precompile a module
    CheckWasmtimeVersion {
        /// The precompiled file to check
        file: String,

        /// Specifies if the module has been compiled with debug support
        #[arg(long)]
        debug: bool,

        /// Wasmtime version used to validate the precompiled module
        #[arg(long, value_enum, default_value = "lts")]
        wasmtime_version: WasmtimeVersion,
    },

    /// Experimental: build a guest runtime for a WIT world
    ///
    /// Needs rustup and clang. Uses pinned stable Rust for LTS and nightly for latest.
    /// Use a runtime with hosts and precompiled components from this version
    /// of hyperlight-wasm.
    ExperimentalBuildRuntime {
        /// The `.wit` file, directory of `.wit` files or wasm-encoded WIT package that defines the world
        wit: PathBuf,

        /// The output file path
        output: PathBuf,

        /// The world to build for. Defaults to the last world in the package.
        #[arg(long)]
        world: Option<String>,

        /// Wasmtime version the runtime uses. Precompile components with the same version.
        #[arg(long, value_enum, default_value = "lts")]
        wasmtime_version: WasmtimeVersion,

        /// Enable component-model async. Precompile components for the runtime with
        /// `compile --component-model-async`. Needs `--wasmtime-version latest`.
        #[arg(long)]
        component_model_async: bool,

        /// Directory for build artifacts, reused by later builds. Runs of this command that share it run one at a time.
        #[arg(long, default_value = "target/hyperlight-wasm-runtime")]
        target_dir: PathBuf,
    },
}

// Only one variant is built, chosen by build.rs.
#[allow(dead_code)]
enum RuntimeSource {
    /// The runtime's manifest in a checkout.
    Path(&'static str),
    /// The top-level directory name and a tar of the runtime crate.
    Archive(&'static str, &'static [u8]),
}

include!(concat!(env!("OUT_DIR"), "/runtime_source.rs"));

type BoxError = Box<dyn std::error::Error>;

/// Returns the runtime's manifest, extracting an embedded source into `target_dir`.
/// The caller holds the lock on `target_dir`.
fn runtime_manifest(target_dir: &Path) -> Result<PathBuf, BoxError> {
    match RUNTIME_SOURCE {
        RuntimeSource::Path(manifest) => Ok(PathBuf::from(manifest)),
        RuntimeSource::Archive(prefix, archive) => {
            const MARKER: &str = ".hyperlight-wasm-aot-extracted";
            let parent = target_dir.join("source");
            let source = parent.join(prefix);
            // The marker shows that an earlier extraction finished.
            let marker = source.join(MARKER);
            if !marker.exists() {
                if source.exists() {
                    fs::remove_dir_all(&source)?;
                }
                tar::Archive::new(archive).unpack(&parent)?;
                // Keep Cargo from treating an enclosing project as the workspace.
                let manifest = source.join("Cargo.toml");
                let mut contents = fs::read_to_string(&manifest)?;
                contents.push_str("\n[workspace]\n");
                fs::write(&manifest, contents)?;
                fs::write(&marker, "")?;
            }
            Ok(source.join("Cargo.toml"))
        }
    }
}

/// Writes `bytes` to a sibling temporary file, then renames it to `path`, so
/// an interrupted write never leaves a partial file at `path`.
fn write_atomic(path: &Path, bytes: &[u8]) -> std::io::Result<()> {
    // The process ID keeps concurrent writers and existing files apart.
    let mut tmp = path.as_os_str().to_owned();
    tmp.push(format!(".{}.tmp", std::process::id()));
    let tmp = PathBuf::from(tmp);
    fs::write(&tmp, bytes)
        .and_then(|()| fs::rename(&tmp, path))
        .inspect_err(|_| {
            let _ = fs::remove_file(&tmp);
        })
}

/// Waits for exclusive use of `target_dir`, which lasts until the returned file is dropped.
fn lock_target_dir(target_dir: &Path) -> Result<fs::File, BoxError> {
    fs::create_dir_all(target_dir)?;
    let lock = fs::File::options()
        .create(true)
        .write(true)
        .truncate(false)
        .open(target_dir.join(".hyperlight-wasm-aot.lock"))?;
    match lock.try_lock() {
        Ok(()) => {}
        Err(fs::TryLockError::WouldBlock) => {
            eprintln!(
                "Waiting for another runtime build in {}",
                target_dir.display()
            );
            lock.lock()?;
        }
        Err(fs::TryLockError::Error(e)) => return Err(e.into()),
    }
    Ok(lock)
}

fn build_runtime(
    wit: &Path,
    output: &Path,
    world: Option<&str>,
    wasmtime_version: WasmtimeVersion,
    component_model_async: bool,
    target_dir: &Path,
) -> Result<(), BoxError> {
    // The runtime resolves a relative WIT_WORLD against its own manifest. Keep
    // symlinked names, since the guest macro picks the parser by extension.
    let wit =
        std::path::absolute(wit).map_err(|e| format!("could not read {}: {e}", wit.display()))?;
    // Cargo runs from the runtime source, so pass it the same directory this
    // process locks and copies from.
    let target_dir = &std::path::absolute(target_dir)?;
    // Every build in `target_dir` writes the same binary path, so hold the
    // lock until this build's binary is copied.
    let _lock = lock_target_dir(target_dir)?;
    let manifest = runtime_manifest(target_dir)?;
    let mut cmd = cargo_hyperlight::cargo()?;
    cmd.toolchain_file(
        manifest
            .parent()
            .ok_or("runtime manifest has no directory")?
            .join(match wasmtime_version {
                WasmtimeVersion::Lts => "rust-toolchain.toml",
                WasmtimeVersion::Latest => "latest/rust-toolchain.toml",
            }),
    )?;
    // Cargo reads `.cargo/config.toml` from its working directory upward, so
    // run it from the runtime source, not the caller's project.
    cmd.env_clear_cargo()
        .env_remove("RUSTC_WORKSPACE_WRAPPER")
        .current_dir(
            manifest
                .parent()
                .ok_or("runtime manifest has no directory")?,
        )
        .arg("build")
        .arg("--release")
        .arg("--target-dir")
        .arg(target_dir)
        .arg("--manifest-path")
        .arg(&manifest)
        .arg("--locked")
        .env("WIT_WORLD", &wit);
    match world {
        Some(world) => cmd.env("WIT_WORLD_NAME", world),
        None => cmd.env_remove("WIT_WORLD_NAME"),
    };
    if wasmtime_version == WasmtimeVersion::Latest {
        cmd.args(["--no-default-features", "--features", "wasmtime_latest"]);
    }

    if component_model_async {
        cmd.args(["--features", "component_model_async"]);
    }

    // `{:#}` keeps the causes, such as why sysroot preparation failed.
    let target = cmd.build_args().target;
    cmd.status().map_err(|e| format!("{e:#}"))?;

    let built = target_dir
        .join(&target)
        .join("release")
        .join("hyperlight-wasm-runtime");
    let copy_error = |e: std::io::Error| {
        format!(
            "could not copy {} to {}: {e}",
            built.display(),
            output.display()
        )
    };
    let built_bytes = fs::read(&built).map_err(copy_error)?;
    // An unchanged runtime keeps its timestamp, so later build steps can skip it.
    // A changed one gets a new timestamp, even when Cargo reused an older binary.
    if fs::read(output).ok().as_ref() != Some(&built_bytes) {
        if let Some(parent) = output.parent().filter(|p| !p.as_os_str().is_empty()) {
            fs::create_dir_all(parent)?;
        }
        write_atomic(output, &built_bytes).map_err(copy_error)?;
    }
    println!(
        "Built guest runtime for {}: {}",
        wit.display(),
        output.display()
    );
    Ok(())
}

fn main() {
    let cli = Cli::parse();

    match cli.command {
        Commands::Compile {
            input,
            output,
            component,
            debug,
            minimal,
            target_selection,
            wasmtime_version,
            component_model_async,
        } => {
            check_component_model_async(wasmtime_version, component_model_async);

            let outfile = match output {
                Some(s) => s,
                None => {
                    let mut path = Path::new(&input).to_path_buf();
                    path.set_extension("aot");
                    path.to_str().unwrap().to_string()
                }
            };

            let target = target_selection.into();

            if debug {
                println!(
                    "Aot Compiling {} to [{}]: {} with debug info and optimizations off ({} wasmtime)",
                    input, target, outfile, wasmtime_version
                );
            } else {
                println!(
                    "Aot Compiling {} to [{}]: {} ({} wasmtime)",
                    input, target, outfile, wasmtime_version
                );
            }

            let config = get_config(
                wasmtime_version,
                debug,
                minimal,
                component_model_async,
                &target,
            );
            let mut engine = wvwv!(config, w::Engine::new(&config).unwrap());
            let bytes = std::fs::read(&input).unwrap();
            let serialized = if component {
                wv!(engine, engine.precompile_component(&bytes).unwrap())
            } else {
                wv!(engine, engine.precompile_module(&bytes).unwrap())
            };
            write_atomic(Path::new(&outfile), &serialized).unwrap();
        }
        Commands::CheckWasmtimeVersion {
            file,
            debug,
            wasmtime_version,
        } => {
            if debug {
                println!(
                    "Checking Wasmtime version used to compile with debug info enabled file: {} ({} wasmtime)",
                    file, wasmtime_version
                );
            } else {
                println!(
                    "Checking Wasmtime version used to compile file: {} ({} wasmtime)",
                    file, wasmtime_version
                );
            }

            // get the wasmtime version used by hyperlight-wasm-aot
            let version_number = wasmtime_version.dependency_version();

            let bytes = std::fs::read(&file).unwrap();
            let precompiled = match wasmtime_version {
                WasmtimeVersion::Lts => {
                    wasmtime_lts::Engine::detect_precompiled(&bytes).map(WasmtimeVersioned::Lts)
                }
                WasmtimeVersion::Latest => {
                    wasmtime::Engine::detect_precompiled(&bytes).map(WasmtimeVersioned::Latest)
                }
            };
            match precompiled {
                Some(WasmtimeVersioned::Lts(wasmtime_lts::Precompiled::Component))
                | Some(WasmtimeVersioned::Latest(wasmtime::Precompiled::Component)) => {
                    println!("The file is an AOT compiled Wasmtime component");
                }
                Some(WasmtimeVersioned::Lts(wasmtime_lts::Precompiled::Module))
                | Some(WasmtimeVersioned::Latest(wasmtime::Precompiled::Module)) => {
                    let target = match get_aot_target(&bytes) {
                        Ok(target) => target,
                        Err(e) => {
                            eprintln!(
                                "Error - {} is not a valid precompiled Wasmtime module: {}",
                                file, e
                            );
                            std::process::exit(1)
                        }
                    };
                    // Modules never use component-model async.
                    let config = get_config(wasmtime_version, debug, false, false, &target);
                    let engine = wvwv!(config, w::Engine::new(&config).unwrap());
                    println!("The file is a valid AOT compiled Wasmtime module");
                    // Wasmtime exposes version mismatches through deserialization errors.
                    wvwv!(
                        engine,
                        match unsafe { w::Module::deserialize(&engine, bytes) } {
                            Ok(_) => println!(
                                "File {} was AOT compiled to '{}' with wasmtime version compatible with: {}",
                                file, target, version_number
                            ),
                            Err(e) => {
                                let error_message = e.to_string();
                                if !error_message.starts_with(
                                    "Module was compiled with incompatible Wasmtime version",
                                ) {
                                    eprintln!("{}", error_message);
                                    return;
                                }
                                let version = error_message
                                    .trim_start_matches(
                                        "Module was compiled with incompatible Wasmtime version ",
                                    )
                                    .trim();
                                println!(
                                    "File {} was AOT compiled to '{}' with wasmtime version: {}",
                                    file, target, version
                                );
                            }
                        }
                    );
                }
                None => {
                    eprintln!(
                        "Error - {} is not a valid AOT compiled Wasmtime module or component",
                        file
                    );
                    std::process::exit(1);
                }
            }
        }
        Commands::ExperimentalBuildRuntime {
            wit,
            output,
            world,
            wasmtime_version,
            component_model_async,
            target_dir,
        } => {
            check_component_model_async(wasmtime_version, component_model_async);

            if let Err(e) = build_runtime(
                &wit,
                &output,
                world.as_deref(),
                wasmtime_version,
                component_model_async,
                &target_dir,
            ) {
                eprintln!("Error - {e}");
                std::process::exit(1);
            }
        }
    }
}

/// Exits with an error if `--component-model-async` is used with Wasmtime LTS, which has no
/// component-model async support.
fn check_component_model_async(wv: WasmtimeVersion, component_model_async: bool) {
    if component_model_async && wv == WasmtimeVersion::Lts {
        eprintln!("Error - --component-model-async needs --wasmtime-version latest");
        std::process::exit(1);
    }
}

/// Returns a new `Config` for the Wasmtime engine with additional settings for AOT compilation.
fn get_config(
    wv: WasmtimeVersion,
    debug: bool,
    minimal: bool,
    component_model_async: bool,
    target: &SupportedTarget,
) -> Config {
    let mut config = Config::new(wv);

    target.apply_wasmtime_config(&mut config);

    // Artifacts record concurrency support, and only load in an engine that matches. Its
    // default follows Wasmtime's `component-model-async` Cargo feature, which this tool
    // enables, so always set it.
    wv!(latest, config.concurrency_support(component_model_async));

    if component_model_async {
        wv!(latest, config.wasm_component_model_async(true));
    }

    // Enable the default features for the Wasmtime engine.
    if debug {
        wv!(config.debug_info(true));
        wv!(config.cranelift_opt_level(w::OptLevel::None));
    }

    if minimal {
        wv!(config.generate_address_map(false));
        wv!(config.native_unwind_info(false));
    }

    config
}

/// Parses the AOT compiled file as an ELF file and extracts the target triple
/// NOTE: These flag bits must match Wasmtime's EF_WASMTIME_PULLEY{64,32} values
/// used when emitting RISC-V ELF object files. If Wasmtime changes these values,
/// this code must be updated accordingly to correctly detect pulley targets.
/// Source of definitions:
/// https://github.com/bytecodealliance/wasmtime/blob/release-42.0.0/crates/environ/src/obj.rs#L26
/// Source of logic for detecting pulley targets:
/// https://github.com/bytecodealliance/wasmtime/blob/release-42.0.0/src/commands/objdump.rs#L408
fn get_aot_target(bytes: &[u8]) -> Result<SupportedTarget, String> {
    const EF_WASMTIME_PULLEY64: u32 = 1 << 3;
    const EF_WASMTIME_PULLEY32: u32 = 1 << 2;

    if let Ok(elf) = ElfFile64::<Endianness>::parse(bytes) {
        match elf.architecture() {
            Architecture::X86_64 => Ok(SupportedTarget::X86_64UnknownHyperlight),
            Architecture::Aarch64 => Ok(SupportedTarget::AArch64UnknownHyperlight),
            Architecture::Riscv64 => {
                let e_flags = match elf.flags() {
                    FileFlags::Elf { e_flags, .. } => e_flags,
                    _ => return Err("Unsupported file format in AOT compiled file".to_string()),
                };

                if e_flags & EF_WASMTIME_PULLEY64 != 0 {
                    Ok(SupportedTarget::WasmtimePulley64)
                } else if e_flags & EF_WASMTIME_PULLEY32 != 0 {
                    Err("Unsupported Riscv64 AOT compiled file: pulley32 artifacts are not supported".to_string())
                } else {
                    Err(
                        "Unsupported Riscv64 AOT compiled file, missing expected e_flags in elf header".to_string()
                    )
                }
            }
            other => Err(format!(
                "Unsupported architecture {other:?} in AOT compiled file"
            )),
        }
    } else {
        Err("Failed to parse AOT compiled file as ELF".to_string())
    }
}
