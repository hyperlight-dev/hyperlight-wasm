{
  inputs.nixpkgs.url = "github:NixOS/nixpkgs/nixos-unstable";
  inputs.nixpkgs-mozilla.url = "github:mozilla/nixpkgs-mozilla/master";
  outputs = { self, nixpkgs, nixpkgs-mozilla, ... } @ inputs:
    rec {
      overlays.fix-rust = self: super: {
        # Work around the nixpkgs-mozilla equivalent of
        # https://github.com/NixOS/nixpkgs/issues/278508 and an
        # incompatibility between nixpkgs-mozilla and makeRustPlatform
        rustChannelOf = args: let
          orig = super.rustChannelOf args;
          patchRustPkg = pkg: (pkg.overrideAttrs (oA: {
            buildCommand = (builtins.replaceStrings
              [ "rustc,rustdoc" "librustc_driver-*.so" ]
              [ "rustc,rustdoc,clippy-driver,cargo-clippy,miri,cargo-miri" "librustc_driver-*.{so,dylib}" ]
              oA.buildCommand) + (let
                wrapperPath = self.path + "/pkgs/build-support/bintools-wrapper/ld-wrapper.sh";
                baseOut = self.clangStdenv.cc.bintools.out;
                getStdenvAttrs = drv: (drv.overrideAttrs (oA: {
                  passthru.origAttrs = oA;
                })).origAttrs;
                baseEnv = (getStdenvAttrs self.clangStdenv.cc.bintools).env;
                baseSubstitutedWrapper = self.replaceVars wrapperPath
                  {
                    inherit (baseEnv)
                      shell coreutils_bin suffixSalt mktemp rm;
                    use_response_file_by_default = "0";
                    prog = null;
                    out = null;
                  };
              in ''
                # work around a bug in the overlay
                ${oA.postInstall}

                # copy over helper scripts that the wrapper needs
                (cd "${baseOut}"; find . -type f \( -name '*.sh' -or -name '*.bash' \) -print0) | while read -d $'\0' script; do
                  mkdir -p "$out/$(dirname "$script")"
                  substitute "${baseOut}/$script" "$out/$script" --replace-quiet "${baseOut}" "$out"
                done

                # TODO: Work out how to make this work with cross builds
                ldlld="$out/lib/rustlib/${self.clangStdenv.targetPlatform.config}/bin/gcc-ld/ld.lld";
                if [ -e "$ldlld" ]; then
                  export prog="$(readlink -f "$ldlld")"
                  rm "$ldlld"
                  substitute ${baseSubstitutedWrapper} "$ldlld" --subst-var "out" --subst-var "prog"
                  chmod +x "$ldlld"
                fi
              '');
            passthru = (oA.passthru or {}) // {
              toolchainVersionAttrs = args;
            };
          })) // {
            targetPlatforms = [ "aarch64-linux" "x86_64-linux" "aarch64-darwin" ];
            badTargetPlatforms = [ ];
          };
          overrideRustPkg = pkg: self.lib.makeOverridable (origArgs:
            patchRustPkg (pkg.override origArgs)
          ) {};
        in builtins.mapAttrs (_: overrideRustPkg) orig;
      };
      gcroots =
        let gcrootForShell = pkg: pkg // derivation (pkg.drvAttrs // {
              origArgs = pkg.drvAttrs.args;
              # assume the builder is bash for now (it always is for
              # stdenv, which is the only thing that we will encounter
              # in this flake).
              args = [ "-c" "declare > $out" ];
            });
        in {
          shells.x86_64-linux.default = gcrootForShell devShells.x86_64-linux.default;
          shells.aarch64-linux.default = gcrootForShell devShells.aarch64-linux.default;
        };
      devShells = nixpkgs.lib.genAttrs nixpkgs.lib.systems.flakeExposed (system: {
        default = let pkgs = import nixpkgs {
          inherit system;
          overlays = [ (import (nixpkgs-mozilla + "/rust-overlay.nix")) overlays.fix-rust ];
        }; in with pkgs; let
          customisedRustChannelOf = args:
            lib.flip builtins.mapAttrs (rustChannelOf args) (_: pkg: pkg.override {
              targets = [
                "x86_64-unknown-linux-gnu"
                "x86_64-pc-windows-msvc" "x86_64-unknown-none"
                "wasm32-wasip1" "wasm32-wasip2" "wasm32-unknown-unknown"
                "aarch64-unknown-none" "aarch64-apple-darwin"
              ];
              extensions = [ "rust-src" ] ++ (if args.channel == "nightly" then [ "miri-preview" ] else []);
            });

          # Hyperlight needs a variety of toolchains, since we use Nightly
          # for rustfmt and old toolchains to verify MSRV
          toolchains = lib.mapAttrs (_: customisedRustChannelOf) {
            stable = {
              date = "2026-10-15";
              channel = "stable";
              sha256 = "fb152be80975c194aa5fc684b2aec3a6e14e2b855efe2faa4e5f8ae6e590f463";
            };
            "1.94.1" = {
              date = "2026-03-26";
              channel = "stable";
              sha256 = "cc2f04dfc883549d683c8cc2a9393f523a3dfbd931f5d5eaef00303cca64a60d";
            };
            nightly = {
              date = "2026-11-01";
              channel = "nightly";
              sha256 = "sha256-2wqUa1sFNg8sdadO5YXcUSwpoBek+e+viCiSqnpUbdM=";
            };
            "1.89" = {
              date = "2025-08-07";
              channel = "stable";
              sha256 = "sha256-+9FmLhAOezBZCOziO0Qct1NOrfpjNsXxc/8I0c7BdKE=";
            };
          };

          rust-platform = makeRustPlatform {
            cargo = toolchains.stable.rust;
            rustc = toolchains.stable.rust;
          };

          manifests = {
            "Cargo.toml" = {
              allowBuiltinFetchGit = true;
            };
            "src/tests/rust_guests/component_sample/Cargo.toml" = {
            };
            "src/tests/rust_guests/greeter_sample/Cargo.toml" = {
            };
            "src/tests/rust_guests/rust_wasm_samples/Cargo.toml" = {
            };
          };
          manifestDeps = lib.mapAttrsToList (manifest: importArguments:
            let lockPath = builtins.replaceStrings [ "toml" ] [ "lock" ] manifest; in
            let lockFile = ./${lockPath}; in
            rust-platform.importCargoLock ({
              inherit lockFile;
            } // importArguments)) manifests;
          # when building a guest with cargo-hyperlight, or when
          # building a miri sysroot for the main workspace, we need to
          # include any crates.io dependencies of the standard library
          # (e.g. rustc-literal-escaper)
          stdlibLocks = lib.mapAttrsToList (_: toolchain:
            "${toolchain.rust}/lib/rustlib/src/rust/library/Cargo.lock"
          ) toolchains;
          stdlibDeps = builtins.map (lockFile:
            rust-platform.importCargoLock { inherit lockFile; }) stdlibLocks;
          deps = pkgs.symlinkJoin {
            name = "cargo-deps";
            paths = stdlibDeps ++ manifestDeps;
          };

          # Script snippet, used in the cargo/rustc wrappers below,
          # which creates a number of .cargo/config.toml files in
          # order to allow using Nix-fetched dependencies (this must
          # be done for the guests, as well as for the main
          # workspace).  Ideally, we would just use environment
          # variables or the --config option to Cargo, but
          # unfortunately that tends not to play well with subcommands
          # like `cargo clippy` and `cargo hyperlight` (see
          # https://github.com/rust-lang/cargo/issues/11031).
          materialiseDeps = let
            sortedManifests = lib.lists.sort (p: q: p > q) (lib.attrNames manifests);
            matchClause = path: ''  */${path}) root="''${manifest%${path}}" ;;'';
            matchClauses = lib.strings.concatStringsSep "\n"
              (builtins.map matchClause sortedManifests);
          in ''
            base_cargo() {
              PATH="$base/bin:$PATH" "$base/bin/cargo" "$@"
            }

            manifest=$(base_cargo locate-project --message-format plain --workspace)
            case "$manifest" in
              ${matchClauses}
            esac
            if [ -f ''${root}/flake.nix ]; then

              sed -i '/# vendor dependency configuration generated by nix/{N;N;N;N;N;d;}' $root/.cargo/config.toml
              cat >>$root/.cargo/config.toml <<EOF
            # vendor dependency configuration generated by nix
            [source.crates-io]
            replace-with = "vendored-sources"

            [source.vendored-sources]
            directory = "${deps}"
            # vendor dependency configuration generated by nix
            [source.hyperlight-release]
            git = "https://github.com/hyperlight-dev/hyperlight"
            branch = "release/v0.20.0"
            replace-with = "vendored-sources"

            EOF

              sed -i '/# vendor dependency configuration generated by nix/{N;d;}' $root/.git/info/exclude
              printf "# vendor dependency configuration generated by nix\n%s\n" "/.cargo" >> $root/.git/info/exclude
            fi

            # libgit2-sys and cargo-hyperlight sysroot builds both end up
            # copying vendored files into the target/ directory. If the
            # files involved came from the Nix store, they will be readonly
            # and a subsequent copy of the same file to the same place will
            # fail. Hack around this issue by making any existing vendored
            # files writable before a build can be run
            find "$(base_cargo metadata --format-version 1 | jq -r '.target_directory')" \( -path '*/build/libgit2-sys-*/out/include' -or -path '*/build/libgit2-sys/*/out/include' -or -path '*/sysroot/include' -or -path '*/libwit_bindgen_cabi*' -or -path '*/build/hyperlight-libc-*/include' -or -path '*/build/hyperlight-libc/*/out/include' \) -print0 | xargs -r -0 chmod u+w -R
          '';

          # Hyperlight scripts use cargo in a bunch of ways that don't
          # make sense for Nix cargo, including the `rustup +toolchain`
          # syntax to use a specific toolchain and `cargo install`, so we
          # build wrappers for rustc and cargo that enable this.  The
          # scripts also use `rustup toolchain install` in some cases, in
          # order to work in CI. Toolchains are supplied by Nix, so rustup
          # provisioning is a no-op, but compiler-location queries must work.
          rustup-like-wrapper = name: pkgs.writeShellScriptBin name
            (let
              clause = name: toolchain: ''
                +${name}) base="${toolchain.rust}"; ;;
                +${name}-${toolchain.rust.toolchainVersionAttrs.date}) base="${toolchain.rust}"; ;;
              '';
              clauses = lib.strings.concatStringsSep "\n"
                (lib.mapAttrsToList clause toolchains);
            in ''
              base="${toolchains.stable.rust}"
              requested="''${RUSTUP_TOOLCHAIN:-}"
              if [[ "$1" == +* ]]; then
                requested="''${1#+}"
                shift
              elif [[ -z "$requested" ]]; then
                dir="$PWD"
                while [[ "$dir" != / ]]; do
                  if [[ -f "$dir/rust-toolchain.toml" ]]; then
                    requested=$(sed -n 's/^channel = "\([^"]*\)".*/\1/p' "$dir/rust-toolchain.toml")
                    break
                  fi
                  dir=$(dirname "$dir")
                done
              fi
              case "+$requested" in
                ${clauses}
                +1.99.1 | +) ;;
                *) echo "Unsupported Rust toolchain: $requested" >&2; exit 1 ;;
              esac
              if [[ "$1" == install ]]; then exit 0; fi
              export RUSTUP_TOOLCHAIN="$requested"
              export PATH="$base/bin:$PATH"
              ${materialiseDeps}
              exec "$base/bin/${name}" "$@"
            '');
          fake-rustup = pkgs.symlinkJoin {
            name = "fake-rustup";
            paths = [
              (pkgs.writeShellScriptBin "rustup" ''
                if [[ "$1" == --quiet ]]; then shift; fi
                if [[ "$1" == which && "$2" == --toolchain ]]; then
                  case "$3" in
                    1.94.1) base="${toolchains."1.94.1".rust}" ;;
                    1.99.1 | stable) base="${toolchains.stable.rust}" ;;
                    *) echo "Unsupported Rust toolchain: $3" >&2; exit 1 ;;
                  esac
                  case "$4" in
                    cargo | rustc | rustdoc) printf '%s/bin/%s\n' "$base" "$4" ;;
                    *) echo "Unsupported Rust tool: $4" >&2; exit 1 ;;
                  esac
                elif [[ "$1" == toolchain && "$2" == install ]] ||
                     [[ "$1" == component && "$2" == add ]] ||
                     [[ "$1" == target && "$2" == add ]]; then
                  exit 0
                else
                  echo "Unsupported rustup command: $*" >&2
                  exit 1
                fi
              '')
              (rustup-like-wrapper "rustc")
              (rustup-like-wrapper "cargo")
            ];
          };

          buildRustPackageClang = rust-platform.buildRustPackage.override { stdenv = clangStdenv; };

          # Keep the version in lockstep with the one pinned in the Justfile.
          # `dev/update-cargo-hyperlight-version.sh` updates both.
          cargo-hyperlight = let
            version = "0.1.15";
            # The .crate tarball is hashed flat, so the pin can be refreshed
            # from the checksum crates.io publishes, without running Nix.
            src = fetchurl {
              url = "https://static.crates.io/crates/cargo-hyperlight/cargo-hyperlight-${version}.crate";
              name = "cargo-hyperlight-${version}.tar.gz";
              sha256 = "cca0d3b8a8a79c7d55aecb3f68afe40675e70871ec7056f30fecee82cff1b877";
            };
          in buildRustPackageClang {
            pname = "cargo-hyperlight";
            inherit version src;
            # The tarball ships a Cargo.lock, so the dependencies need no
            # vendor hash of their own.
            cargoDeps = rust-platform.importCargoLock {
              lockFile = runCommand "cargo-hyperlight-${version}-Cargo.lock" {}
                "tar -xzOf ${src} cargo-hyperlight-${version}/Cargo.lock > $out";
            };
            doCheck = false;
          };

          # TODO: replace with Nix toolchain when nixos/nixpkgs#537433 is done
          wasi-sdk-bin = stdenvNoCC.mkDerivation (finalAttrs: let
            major = lib.versions.major finalAttrs.version;
            arch = if pkgs.stdenv.buildPlatform.isAarch64 then "arm64" else
              if pkgs.stdenv.buildPlatform.isx86_64 then "x86_64" else
                builtins.throw "wasi-sdk not supported on ${pkgs.stdenv.buildPlatform.system}";
            os = if pkgs.stdenv.buildPlatform.isLinux then "linux" else
              if pkgs.stdenv.buildPlatform.isDarwin then "macos" else
                builtins.throw "wasi-sdk not supported on ${pkgs.stdenv.buildPlatform.system}";
          in {
            pname = "wasi-sdk";
            version = "25.0";
            src = pkgs.fetchurl {
              url = "https://github.com/WebAssembly/wasi-sdk/releases/download/wasi-sdk-${major}/wasi-sdk-${finalAttrs.version}-${arch}-${os}.tar.gz";
              hash = "sha256-R/zK2LJJjyI54F4RFcP/xlK/N+feL4j7ZLLWY8l2zi0=";
            };
            nativeBuildInputs = [
              autoPatchelfHook
            ];
            buildInputs = [
              stdenv.cc.cc.lib
            ];
            installPhase = ''
              cp -r . $out
            '';
      });
        in (buildRustPackageClang (mkDerivationAttrs: {
          pname = "hyperlight";
          version = "0.0.0";
          src = lib.cleanSource ./.;
          cargoDeps = deps;

          nativeBuildInputs = [
            azure-cli
            just
            dotnet-sdk_9
            llvmPackages_18.llvm
            gh
            lld
            pkg-config
            ffmpeg
            mkvtoolnix
            wasm-tools
            jq
            jaq
            gdb
            zlib
            cargo-hyperlight
            cargo-component
            typos
            flatbuffers
            cargo-fuzz
            wit-bindgen
          ] ++ (if system == "x86_64-linux" || system == "aarch64-linux"
                then [ valgrind ]
                else []);
          buildInputs = [
            pango
            cairo
            openssl
          ];

          auditable = false;

          LIBCLANG_PATH = "${pkgs.llvmPackages_18.libclang.lib}/lib";
          # Use unwrapped clang for compiling guests
          HYPERLIGHT_GUEST_clang = "${clang.cc}/bin/clang";
          # Use wasi-sdk built for Nix cross toolchain
          WASI_SDK_PATH = "${wasi-sdk-bin}";

          RUST_NIGHTLY = "${toolchains.nightly.rust}";
          # Set this through shellHook rather than nativeBuildInputs to be
          # really sure that it overrides the real cargo.
          postHook = ''
            export PATH="${fake-rustup}/bin:$PATH"
          '';
        })).overrideAttrs(oA: {
          hardeningDisable = [ "all" ];
        });
      });
    };
}
