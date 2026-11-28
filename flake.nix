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
            pname = "truckersmp-linux";
            version = "0.1.0";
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
              install -Dm644 assets/truckersmp-linux.desktop \
                $out/share/applications/truckersmp-linux.desktop
              install -Dm644 assets/icon.svg \
                $out/share/icons/hicolor/scalable/apps/truckersmp-linux.svg
              install -Dm644 LICENSE \
                $out/share/doc/truckersmp-linux/LICENSE
              install -Dm644 THIRD_PARTY_NOTICES.md \
                $out/share/doc/truckersmp-linux/THIRD_PARTY_NOTICES.md
              install -Dm644 assets/fonts/OFL-Inter.txt \
                $out/share/doc/truckersmp-linux/fonts/OFL-Inter.txt
              install -Dm644 assets/fonts/OFL-JetBrainsMono.txt \
                $out/share/doc/truckersmp-linux/fonts/OFL-JetBrainsMono.txt
              install -Dm644 assets/fonts/LICENSE-NerdFonts.txt \
                $out/share/doc/truckersmp-linux/fonts/LICENSE-NerdFonts.txt
              wrapProgram $out/bin/truckersmp-linux \
                --prefix LD_LIBRARY_PATH : ${pkgs.lib.makeLibraryPath runtimeLibs} \
                --prefix PATH : ${pkgs.lib.makeBinPath [ pkgs.python3 pkgs.xdg-utils ]}
            '';

            meta = with pkgs.lib; {
              description = "Native Linux launcher for TruckersMP";
              license = licenses.mit;
              mainProgram = "truckersmp-linux";
              platforms = [ "x86_64-linux" ];
            };
          };
        in
        {
          default = app;
          truckersmp-linux = app;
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
          program = "${self.packages.${pkgs.system}.default}/bin/truckersmp-linux";
        };
        build-appimage = {
          type = "app";
          program = toString (pkgs.writeShellScript "build-truckersmp-appimage" ''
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
