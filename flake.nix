{
  description = "epubs2dirs — author-oriented EPUB, PDF, and DJVU symlink views for dir2opds";

  inputs = {
    nixpkgs.url = "github:NixOS/nixpkgs/nixos-unstable";
  };

  outputs =
    { self, nixpkgs }:
    let
      lib = nixpkgs.lib;

      systems = [
        "x86_64-linux"
        "aarch64-linux"
        "x86_64-darwin"
        "aarch64-darwin"
      ];

      forAllSystems = f: lib.genAttrs systems (system: f nixpkgs.legacyPackages.${system});

      mkPackage = pkgs: pkgs.callPackage ./nix/package.nix { };

      moduleChecks =
        pkgs:
        let
          system = pkgs.stdenv.hostPlatform.system;

          evalConfig =
            extra:
            (lib.nixosSystem {
              inherit system;
              modules = [
                self.nixosModules.default
                ({ ... }: {
                  system.stateVersion = "26.11";
                  services.epubs2dirs = {
                    enable = true;
                  }
                  // extra;
                })
              ];
            }).config;

          settingsConfig = evalConfig {
            settings = {
              root = "/srv/books";
              by_author = "By Author";
              author_dir_style = "heading-no-dates";
            };
          };

          configFileConfig = evalConfig {
            configFile = pkgs.writeText "epubs2dirs-test.toml" ''
              root = "/srv/books"
              by_author = "By Author"
            '';
          };

          check =
            name: source:
            pkgs.runCommand name { } ''
              test -e ${source}
              touch $out
            '';
        in
        lib.optionalAttrs pkgs.stdenv.hostPlatform.isLinux {
          module-settings = check "epubs2dirs-module-settings" (
            settingsConfig.environment.etc."epubs2dirs/config.toml".source
          );

          module-config-file = check "epubs2dirs-module-config-file" (
            configFileConfig.environment.etc."epubs2dirs/config.toml".source
          );

          module-service = check "epubs2dirs-module-service" (
            pkgs.writeText "epubs2dirs-module-service.json" (
              builtins.toJSON {
                execStart = settingsConfig.systemd.services.epubs2dirs.serviceConfig.ExecStart;
                user = settingsConfig.systemd.services.epubs2dirs.serviceConfig.User;
                group = settingsConfig.systemd.services.epubs2dirs.serviceConfig.Group;
                cacheDirectory = settingsConfig.systemd.services.epubs2dirs.serviceConfig.CacheDirectory;
                environment = settingsConfig.systemd.services.epubs2dirs.serviceConfig.Environment;
                wantedBy = settingsConfig.systemd.services.epubs2dirs.wantedBy;
                timerWantedBy = settingsConfig.systemd.timers.epubs2dirs.wantedBy;
                timerConfig = settingsConfig.systemd.timers.epubs2dirs.timerConfig;
                userCreated = settingsConfig.users.users ? epubs2dirs;
                groupCreated = settingsConfig.users.groups ? media;
              }
            )
          );
        };
    in
    {
      packages = forAllSystems (pkgs: {
        default = mkPackage pkgs;
        epubs2dirs = mkPackage pkgs;
      });

      apps = forAllSystems (pkgs: {
        default = {
          type = "app";
          program = "${self.packages.${pkgs.stdenv.hostPlatform.system}.default}/bin/epubs2dirs";
          meta = {
            description = "Create author-oriented symlink views of an EPUB, PDF, and DJVU library for dir2opds";
          };
        };
      });

      overlays.default = final: _prev: {
        epubs2dirs = final.callPackage ./nix/package.nix { };
      };

      nixosModules = {
        default = ./nix/module.nix;
        epubs2dirs = ./nix/module.nix;
      };

      devShells = forAllSystems (pkgs: {
        default = pkgs.mkShell {
          packages = with pkgs; [
            cargo
            rustc
            rustfmt
            clippy
            rust-analyzer
            pkg-config
            nixfmt
          ];

          RUST_BACKTRACE = "1";
          RUST_SRC_PATH = "${pkgs.rustPlatform.rustLibSrc}";

          shellHook = ''
            echo "epubs2dirs devshell"
            echo "  rustc: $(rustc --version)"
            echo "  cargo: $(cargo --version)"
          '';
        };
      });

      checks = forAllSystems (
        pkgs:
        {
          package = self.packages.${pkgs.stdenv.hostPlatform.system}.default;
        }
        // moduleChecks pkgs
      );

      formatter = forAllSystems (pkgs: pkgs.nixfmt);
    };
}
