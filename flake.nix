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
                ]);
            };
            cargoLock.lockFile = ./Cargo.lock;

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
        in
        {
          default = pkgs.mkShell {
            nativeBuildInputs = with pkgs; [
              cargo
              rustc
              rustfmt
              clippy
              pkg-config
              gcc
              python3
            ];
            buildInputs = with pkgs; [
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
            MINGW_LDFLAGS = "-L${mcfgthread}/lib";
            MINGW_CC = "${mingw}/bin/x86_64-w64-mingw32-gcc";
            RUST_BACKTRACE = "1";
            shellHook = ''
              export LD_LIBRARY_PATH="${
                pkgs.lib.makeLibraryPath [
                  pkgs.fontconfig
                  pkgs.freetype
                  pkgs.libGL
                  pkgs.libxkbcommon
                  pkgs.wayland
                  pkgs.libX11
                  pkgs.libxcursor
                  pkgs.libXi
                  pkgs.libXrandr
                  pkgs.libXinerama
                ]
              }''${LD_LIBRARY_PATH:+:$LD_LIBRARY_PATH}"
            '';
          };
        }
      );

      apps = forAllSystems (pkgs: {
        default = {
          type = "app";
          program = "${self.packages.${pkgs.system}.default}/bin/truckersmp-linux";
        };
      });
    };
}
