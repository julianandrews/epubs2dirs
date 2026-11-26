{
  config,
  lib,
  pkgs,
  ...
}:

let
  inherit (lib)
    mkIf
    mkOption
    optionalAttrs
    types
    ;

  cfg = config.services.epubs2dirs;

  defaultUser = "epubs2dirs";
  defaultGroup = "media";
  configPath = "/etc/epubs2dirs/config.toml";

  tomlSettings =
    if cfg.settings == null then
      { }
    else
      lib.filterAttrs (_: value: value != null) {
        root = cfg.settings.root;
        by_author = cfg.settings.by_author;
        author_dir_style = cfg.settings.author_dir_style;
      };

  generatedConfig = (pkgs.formats.toml { }).generate "epubs2dirs.toml" tomlSettings;
in
{
  options.services.epubs2dirs = {
    enable = mkOption {
      type = types.bool;
      default = false;
      description = "Whether to enable epubs2dirs.";
    };

    package = mkOption {
      type = types.package;
      default = pkgs.callPackage ./package.nix { };
      defaultText = lib.literalExpression "pkgs.callPackage ./package.nix { }";
      description = "The epubs2dirs package to use.";
    };

    settings = mkOption {
      type = types.nullOr (
        types.submodule {
          options = {
            root = mkOption {
              type = types.str;
              description = "Absolute path to the book library root.";
              example = "/srv/books";
            };

            by_author = mkOption {
              type = types.nullOr types.str;
              default = null;
              description = "By Author output directory. Relative paths resolve under root.";
              example = "By Author";
            };

            author_dir_style = mkOption {
              type = types.nullOr (
                types.enum [
                  "heading-no-dates"
                  "heading"
                ]
              );
              default = null;
              description = "How LC headings are rendered as directory names.";
            };
          };
        }
      );
      default = null;
      description = ''
        Settings rendered as TOML into ${configPath}.
        Mutually exclusive with `configFile`.
      '';
    };

    configFile = mkOption {
      type = types.nullOr types.path;
      default = null;
      description = ''
        Existing TOML configuration installed at ${configPath}.
        Its `root` should be absolute. Mutually exclusive with `settings`.
      '';
    };

    user = mkOption {
      type = types.str;
      default = defaultUser;
      description = "User to run the service as. Custom users must already exist.";
    };

    group = mkOption {
      type = types.str;
      default = defaultGroup;
      description = "Group to run the service as. The module declares this group.";
    };

    supplementaryGroups = mkOption {
      type = types.listOf types.str;
      default = [ ];
      description = "Additional groups granted to the service.";
      example = [ "books" ];
    };

    extraArgs = mkOption {
      type = types.listOf types.str;
      default = [ ];
      description = "Extra command-line arguments passed to epubs2dirs.";
      example = [ "--strict" ];
    };

    timer = {
      enable = mkOption {
        type = types.bool;
        default = true;
        description = "Whether to enable the periodic epubs2dirs timer.";
      };

      onCalendar = mkOption {
        type = types.str;
        default = "daily";
        description = "systemd OnCalendar expression for the timer.";
        example = "*-*-* 03:30:00";
      };

      randomizedDelaySec = mkOption {
        type = types.str;
        default = "15m";
        description = "Random delay added to timer runs.";
      };

      persistent = mkOption {
        type = types.bool;
        default = true;
        description = "Run a missed job after the machine was off.";
      };
    };
  };

  config = mkIf cfg.enable {
    assertions = [
      {
        assertion = (cfg.settings != null) != (cfg.configFile != null);
        message = "services.epubs2dirs: set exactly one of `settings` or `configFile`.";
      }
      {
        assertion = cfg.settings == null || lib.hasPrefix "/" cfg.settings.root;
        message = "services.epubs2dirs.settings.root must be an absolute path string.";
      }
    ];

    environment.etc."epubs2dirs/config.toml".source =
      if cfg.configFile != null then cfg.configFile else generatedConfig;

    users.groups = optionalAttrs (cfg.group != "root") {
      ${cfg.group} = { };
    };

    users.users = optionalAttrs (cfg.user == defaultUser) {
      ${defaultUser} = {
        isSystemUser = true;
        group = cfg.group;
      };
    };

    systemd.services.epubs2dirs = {
      description = "Generate author-oriented book symlink view";
      after = [ "network-online.target" ];
      wants = [ "network-online.target" ];
      wantedBy = lib.optional (!cfg.timer.enable) "multi-user.target";

      unitConfig = optionalAttrs (cfg.settings != null) {
        RequiresMountsFor = [ cfg.settings.root ];
      };

      serviceConfig = {
        Type = "oneshot";
        User = cfg.user;
        Group = cfg.group;
        ExecStart = lib.escapeShellArgs (
          [
            "${cfg.package}/bin/epubs2dirs"
            "--config"
            configPath
          ]
          ++ cfg.extraArgs
        );
        CacheDirectory = "epubs2dirs";
        Environment = [ "XDG_CACHE_HOME=/var/cache" ];
        TimeoutStartSec = "6h";
      }
      // optionalAttrs (cfg.supplementaryGroups != [ ]) {
        SupplementaryGroups = cfg.supplementaryGroups;
      };
    };

    systemd.timers.epubs2dirs = mkIf cfg.timer.enable {
      description = "Periodic epubs2dirs run";
      wantedBy = [ "timers.target" ];
      timerConfig = {
        OnCalendar = cfg.timer.onCalendar;
        RandomizedDelaySec = cfg.timer.randomizedDelaySec;
        Persistent = cfg.timer.persistent;
        Unit = "epubs2dirs.service";
      };
    };
  };
}
