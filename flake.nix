{
  description = "A native Linux launcher for TruckersMP";

  inputs.nixpkgs.url = "github:NixOS/nixpkgs/nixos-unstable";

  outputs =
    { self, nixpkgs }:
    let
      systems = [
        "x86_64-linux"
      ];
      forAllSystems = f: nixpkgs.lib.genAttrs systems (system: f nixpkgs.legacyPackages.${system});
    in
    {
      packages = forAllSystems (
        pkgs:
        let
          mingw = pkgs.pkgsCross.mingw-msvcrt-x86_64.stdenv.cc;
          mcfgthread = pkgs.pkgsCross.mingw-msvcrt-x86_64.windows.mcfgthreads;
          runtimeLibs = with pkgs; [
            fontconfig
            freetype
            libGL
            libxkbcommon
            wayland
            libX11
            libxcursor
            libXi
            libXrandr
            libXinerama
          ];
          app = pkgs.rustPlatform.buildRustPackage {
            pname = "haulnix";
            version = (builtins.fromTOML (builtins.readFile ./Cargo.toml)).package.version;
            src = pkgs.lib.cleanSourceWith {
              src = ./.;
              filter = name: type: let
                base = baseNameOf (toString name);
              in
                !(builtins.elem base [
                  "target"
                  "result"
                  ".git"
                  ".direnv"
                  "dist"
                  "AppDir"
                ])
                && !(pkgs.lib.hasPrefix ".appimage-" base)
                && !(pkgs.lib.hasSuffix ".AppImage" base);
            };
            cargoLock.lockFile = ./Cargo.lock;
            checkType = "debug";

            nativeBuildInputs = with pkgs; [
              pkg-config
              gcc
              makeWrapper
            ];
            buildInputs = runtimeLibs;
            env = {
              MINGW_CC = "${mingw}/bin/x86_64-w64-mingw32-gcc";
              MINGW_LDFLAGS = "-L${mcfgthread}/lib";
            };

            postInstall = ''
              install -Dm644 assets/dev.invrs.haulnix.desktop \
                $out/share/applications/dev.invrs.haulnix.desktop
              install -Dm644 assets/dev.invrs.haulnix.svg \
                $out/share/icons/hicolor/scalable/apps/dev.invrs.haulnix.svg
              install -Dm644 assets/dev.invrs.haulnix.metainfo.xml \
                $out/share/metainfo/dev.invrs.haulnix.metainfo.xml
              install -Dm644 LICENSE \
                $out/share/doc/haulnix/LICENSE
              install -Dm644 THIRD_PARTY_NOTICES.md \
                $out/share/doc/haulnix/THIRD_PARTY_NOTICES.md
              install -Dm644 assets/fonts/OFL-Inter.txt \
                $out/share/doc/haulnix/fonts/OFL-Inter.txt
              install -Dm644 assets/fonts/OFL-JetBrainsMono.txt \
                $out/share/doc/haulnix/fonts/OFL-JetBrainsMono.txt
              install -Dm644 assets/fonts/LICENSE-NerdFonts.txt \
                $out/share/doc/haulnix/fonts/LICENSE-NerdFonts.txt
              wrapProgram $out/bin/haulnix \
                --prefix LD_LIBRARY_PATH : ${pkgs.lib.makeLibraryPath runtimeLibs} \
                --prefix PATH : ${pkgs.lib.makeBinPath [ pkgs.python3 pkgs.xdg-utils ]}
            '';

            meta = with pkgs.lib; {
              description = "Native Linux launcher for TruckersMP";
              license = licenses.mit;
              mainProgram = "haulnix";
              platforms = [ "x86_64-linux" ];
            };
          };
        in
        {
          default = app;
          haulnix = app;
        }
      );

      devShells = forAllSystems (
        pkgs:
        let
          mingw = pkgs.pkgsCross.mingw-msvcrt-x86_64.stdenv.cc;
          mcfgthread = pkgs.pkgsCross.mingw-msvcrt-x86_64.windows.mcfgthreads;
          runtimeLibs = with pkgs; [
            fontconfig
            freetype
            libGL
            libxkbcommon
            wayland
            libX11
            libxcursor
            libXi
            libXrandr
            libXinerama
          ];
          appimageTools = with pkgs; [
            patchelf
            file
            librsvg
            squashfs-tools
            zsync
            desktop-file-utils
            appstream
            appimage-run
            fuse3
            curl
            wget
            binutils
          ];
          shell = pkgs.mkShell {
            nativeBuildInputs = with pkgs; [
              cargo
              cargo-deny
              cargo-machete
              rustc
              rustfmt
              clippy
              pkg-config
              gcc
              python3
            ] ++ appimageTools;
            buildInputs = runtimeLibs;
            MINGW_LDFLAGS = "-L${mcfgthread}/lib";
            MINGW_CC = "${mingw}/bin/x86_64-w64-mingw32-gcc";
            APPIMAGE_EXTRACT_AND_RUN = "1";
            RUST_BACKTRACE = "1";
            shellHook = ''
              export LD_LIBRARY_PATH="${
                pkgs.lib.makeLibraryPath runtimeLibs
              }''${LD_LIBRARY_PATH:+:$LD_LIBRARY_PATH}"
            '';
          };
        in
        {
          default = shell;
          # Same environment; convenient for local AppImage builds.
          appimage = shell;
        }
      );

      apps = forAllSystems (pkgs: {
        default = {
          type = "app";
          program = "${self.packages.${pkgs.system}.default}/bin/haulnix";
        };
        build-appimage = {
          type = "app";
          program = toString (pkgs.writeShellScript "build-haulnix-appimage" ''
            if [ ! -x ./scripts/build-appimage.sh ]; then
              echo "Run this from the project checkout." >&2
              exit 1
            fi
            exec ${pkgs.nix}/bin/nix --extra-experimental-features "nix-command flakes" \
              develop ${self.outPath}#appimage --command ./scripts/build-appimage.sh "$@"
          '');
        };
      });
    };
}
