# The NixOS module `services.controlroom` (spec §14): the controlroom host.
#
# - `controlroom`: controlroom-web with the controller, a hardened unit as the static user
#   `controlroom` (it joins the agents' group, `controlroom-agents`, to reach their vsock sockets,
#   and the accounts service's group to reach its models socket). It holds no provider secret.
# - `controlroom-accounts` (`services.controlroom.accounts`): the accounts service, as its own
#   user: the model accounts and their sign-ins, its models socket for the controller and its
#   credentials socket for the egress processes.
# - the agents (`services.controlroom.agents.<name>`, ./microvm/agents.nix): each a microVM with
#   its egress unit; the manifest /etc/controlroom/agents.json is how the controller finds them.
#
# The flake exports it as `nixosModules.default`, with microvm.nix's host module and the packages
# defaulting to the flake's own.
#
# Secrets never enter the Nix store: they are absolute paths to files (e.g. sops-nix or agenix
# outputs, readable by root only), handed to the service with `LoadCredential=`, which systemd
# reads as root. The generated configuration names them by credential: oidc-client-id,
# oidc-client-secret and vapid-key.
#
# The server listens on loopback; the reverse proxy (TLS, the public name) and the identity
# provider's client registration belong to the deployer's own configuration.
{
  config,
  lib,
  pkgs,
  ...
}:
let
  inherit (lib) mkOption types;
  cfg = config.services.controlroom;
  oidc = cfg.auth.oidc;
  settingsFormat = pkgs.formats.toml { };

  credentials = {
    oidc-client-id = if cfg.auth.mode == "oidc" then oidc.clientIdFile else null;
    oidc-client-secret = if cfg.auth.mode == "oidc" then oidc.clientSecretFile else null;
    vapid-key = cfg.push.vapidPrivateKeyFile;
  };
  loadedCredentials = lib.filterAttrs (_: file: file != null) credentials;

  listen =
    if lib.hasInfix ":" cfg.listenAddress then
      "[${cfg.listenAddress}]:${toString cfg.port}"
    else
      "${cfg.listenAddress}:${toString cfg.port}";
  isLoopback = lib.hasPrefix "127." cfg.listenAddress || cfg.listenAddress == "::1";

  configFile = settingsFormat.generate "controlroom-web.toml" cfg.settings;

  # The accounts service's models socket (for the controller); its credentials socket (for the
  # egress processes) is `agentHost.accountsSocket`.
  modelsSocket = "/run/controlroom-accounts/models.sock";
  accountsState = "/var/lib/controlroom-accounts";
in
{
  imports = [ ./microvm/agents.nix ];

  options.services.controlroom = {
    enable = lib.mkEnableOption "controlroom, the web server supervising pi coding agents";

    package = mkOption {
      type = types.package;
      description = "The controlroom-web package (it bundles the UI).";
    };

    listenAddress = mkOption {
      type = types.str;
      default = "127.0.0.1";
      description = ''
        The address to listen on. Keep it on loopback behind a TLS-terminating reverse proxy;
        a non-loopback address requires OIDC.
      '';
    };

    port = mkOption {
      type = types.port;
      default = 8080;
      description = "The TCP port to listen on.";
    };

    publicUrl = mkOption {
      type = types.nullOr types.str;
      default = null;
      example = "https://controlroom.example.com";
      description = ''
        The origin browsers use: a bare https origin (the app is served at `/`). It defines
        the OIDC redirect URI (`<publicUrl>/auth/callback`), the Host allowlist and the
        expected Origin; forwarded headers are never trusted. Required with OIDC.
      '';
    };

    auth = {
      mode = mkOption {
        type = types.enum [
          "oidc"
          "dev-token"
        ];
        default = "oidc";
        description = ''
          `oidc` for deployments. `dev-token` (a random sign-in token in the state directory)
          is for development and tests on a loopback address only.
        '';
      };

      oidc = {
        issuer = mkOption {
          type = types.nullOr types.str;
          default = null;
          example = "https://id.example.com";
          description = "The OIDC issuer; its discovery document is fetched from `<issuer>/.well-known/openid-configuration`.";
        };

        clientId = mkOption {
          type = types.nullOr types.str;
          default = null;
          example = "controlroom";
          description = "The client id. Set this or `clientIdFile`.";
        };

        clientIdFile = mkOption {
          type = types.nullOr types.path;
          default = null;
          description = "A file holding the client id, for identity providers whose client ids are generated secrets. Set this or `clientId`.";
        };

        clientSecretFile = mkOption {
          type = types.nullOr types.path;
          default = null;
          description = "A file holding the client secret (the confidential client authenticates with `client_secret_basic`).";
        };

        allowedSubjects = mkOption {
          type = types.listOf types.str;
          default = [ ];
          description = "OIDC subjects (`sub`) that may sign in: users. Re-checked on every request.";
        };

        allowedGroups = mkOption {
          type = types.listOf types.str;
          default = [ ];
          example = [ "controlroom" ];
          description = "Members of these groups (the `groups` claim) may sign in: users. Re-checked on every request.";
        };

        adminSubjects = mkOption {
          type = types.listOf types.str;
          default = [ ];
          description = "OIDC subjects that are admins: users who also have Settings › Models (the model accounts) and every agent without an access list. They may sign in. Re-checked on every request.";
        };

        adminGroups = mkOption {
          type = types.listOf types.str;
          default = [ ];
          example = [ "controlroom-admins" ];
          description = "Members of these groups are admins (and may sign in). Re-checked on every request.";
        };
      };
    };

    push = {
      vapidPrivateKeyFile = mkOption {
        type = types.nullOr types.path;
        default = null;
        description = ''
          The VAPID private key for Web Push: a PKCS#8 PEM P-256 key, e.g.
          `openssl genpkey -algorithm EC -pkeyopt ec_paramgen_curve:P-256`, or a base64url raw
          scalar. The public key is derived from it. Without it, Web Push is off.
        '';
      };

      subject = mkOption {
        type = types.nullOr types.str;
        default = null;
        example = "mailto:alice@example.com";
        description = "The VAPID contact (`mailto:` or `https:`) push services see. Defaults to `publicUrl`.";
      };
    };

    accounts = {
      package = mkOption {
        type = types.package;
        description = "The controlroom-accounts package.";
      };
      piBundle = mkOption {
        type = types.package;
        description = ''
          The controlroom-pi bundle the accounts service signs in and refreshes sign-ins with
          (pi's own flows), and lists pi's providers and models with.
        '';
      };
    };

    settings = mkOption {
      type = types.submodule { freeformType = settingsFormat.type; };
      default = { };
      example = {
        session_ttl_days = 14;
      };
      description = ''
        controlroom-web's TOML configuration (see `crates/web/src/config`). The options above
        set their keys; use this for the others, e.g. `session_ttl_days`.
      '';
    };
  };

  config = lib.mkIf cfg.enable {
    assertions =
      let
        isOidc = cfg.auth.mode == "oidc";
      in
      [
        {
          assertion = isOidc -> cfg.publicUrl != null && lib.hasPrefix "https://" cfg.publicUrl;
          message = "services.controlroom.publicUrl must be set to an https origin with OIDC (it defines the redirect URI and the allowed Host and Origin).";
        }
        {
          assertion = isOidc -> oidc.issuer != null && oidc.clientSecretFile != null;
          message = "services.controlroom.auth.oidc needs issuer and clientSecretFile.";
        }
        {
          assertion = isOidc -> (oidc.clientId == null) != (oidc.clientIdFile == null);
          message = "services.controlroom.auth.oidc needs exactly one of clientId and clientIdFile.";
        }
        {
          assertion =
            isOidc
            -> oidc.allowedSubjects != [ ]
              || oidc.allowedGroups != [ ]
              || oidc.adminSubjects != [ ]
              || oidc.adminGroups != [ ];
          message = "services.controlroom.auth.oidc needs allowedSubjects, allowedGroups, adminSubjects or adminGroups; nobody could sign in.";
        }
        {
          assertion = !isOidc -> isLoopback;
          message = "services.controlroom.auth.mode = \"dev-token\" is only allowed on a loopback listenAddress.";
        }
      ];

    services.controlroom.settings = lib.mkMerge [
      {
        inherit listen;
        # Relative secret paths name credentials (LoadCredential below).
        auth.mode = cfg.auth.mode;
        agents_manifest = "/etc/controlroom/agents.json";
        accounts_socket = modelsSocket;
        # The agents' lifecycle: polkit lets this user start, stop and restart their VM units.
        systemctl = "${config.systemd.package}/bin/systemctl";
      }
      (lib.mkIf (cfg.publicUrl != null) { public_url = cfg.publicUrl; })
      (lib.mkIf (cfg.auth.mode == "oidc") {
        auth.oidc = {
          issuer = oidc.issuer;
          client_secret_file = "oidc-client-secret";
          allowed_subjects = oidc.allowedSubjects;
          allowed_groups = oidc.allowedGroups;
          admin_subjects = oidc.adminSubjects;
          admin_groups = oidc.adminGroups;
        }
        // (
          if oidc.clientIdFile != null then
            { client_id_file = "oidc-client-id"; }
          else
            { client_id = oidc.clientId; }
        );
      })
      (lib.mkIf (cfg.push.vapidPrivateKeyFile != null) {
        push = {
          vapid_key_file = "vapid-key";
        }
        // lib.optionalAttrs (cfg.push.subject != null) { inherit (cfg.push) subject; };
      })
    ];

    # Also without agents (./microvm/agents.nix writes it with them), so the controller tells
    # none from a broken install.
    environment.etc."controlroom/agents.json".source = cfg.agentHost.manifest;

    users.users = {
      # The controller: the agents' vsock sockets (controlroom-agents, joined in
      # ./microvm/agents.nix) and the accounts service's models socket.
      controlroom = {
        isSystemUser = true;
        group = "controlroom";
        extraGroups = [ "controlroom-accounts" ];
      };
      # Its CLI runs as this user, in a login shell (these packages are on its PATH there):
      # `sudo su -s /bin/sh -l controlroom-accounts -c 'controlroom-accounts login <provider>'`.
      controlroom-accounts = {
        isSystemUser = true;
        group = "controlroom-accounts";
        # To give the credentials socket to the egress users' group.
        extraGroups = [ "controlroom-credentials" ];
        home = accountsState;
        packages = [
          cfg.accounts.package
          cfg.accounts.piBundle
        ];
      };
    };
    users.groups = {
      controlroom = { };
      controlroom-accounts = { };
      controlroom-credentials = { };
    };

    systemd.services.controlroom-accounts = {
      description = "controlroom accounts service (model accounts and their credentials)";
      wantedBy = [ "multi-user.target" ];
      wants = [ "network-online.target" ];
      after = [ "network-online.target" ];
      # pi's own sign-in, refresh and model list (the bundle's helpers, on PATH).
      path = [ cfg.accounts.piBundle ];
      serviceConfig = {
        ExecStart = lib.concatStringsSep " " [
          (lib.getExe cfg.accounts.package)
          "serve"
          "--models-socket ${modelsSocket}"
          "--credentials-socket ${cfg.agentHost.accountsSocket}"
          "--credentials-socket-group controlroom-credentials"
          "--manifest /etc/controlroom/agents.json"
        ];
        User = "controlroom-accounts";
        Group = "controlroom-accounts";
        Restart = "on-failure";
        RestartSec = "5s";
        StateDirectory = "controlroom-accounts";
        StateDirectoryMode = "0700";
        # Its sockets carry their own modes and groups.
        RuntimeDirectory = "controlroom-accounts";
        RuntimeDirectoryMode = "0755";
        UMask = "0077";
        OOMScoreAdjust = -500;

        # Hardening that leaves Node (pi's sign-in and refresh) working: no
        # MemoryDenyWriteExecute.
        CapabilityBoundingSet = "";
        NoNewPrivileges = true;
        ProtectSystem = "strict";
        ProtectHome = true;
        PrivateTmp = true;
        PrivateDevices = true;
        ProtectClock = true;
        ProtectControlGroups = true;
        ProtectHostname = true;
        ProtectKernelLogs = true;
        ProtectKernelModules = true;
        ProtectKernelTunables = true;
        ProtectProc = "invisible";
        RestrictAddressFamilies = [
          "AF_INET"
          "AF_INET6"
          "AF_UNIX"
        ];
        RestrictNamespaces = true;
        RestrictRealtime = true;
        RestrictSUIDSGID = true;
        LockPersonality = true;
        SystemCallArchitectures = "native";
        SystemCallFilter = [ "@system-service" ];
      };
    };

    systemd.services.controlroom = {
      description = "controlroom web server";
      wantedBy = [ "multi-user.target" ];
      wants = [ "network-online.target" ];
      # The accounts service's socket exists before the controller connects (it retries anyway).
      after = [
        "network-online.target"
        "controlroom-accounts.service"
      ];
      # Keep restarting (e.g. while a credential is still missing) instead of giving up.
      startLimitIntervalSec = 0;

      serviceConfig = {
        ExecStart = "${lib.getExe' cfg.package "controlroom-web"} --config ${configFile}";
        Restart = "on-failure";
        RestartSec = "5s";

        User = "controlroom";
        Group = "controlroom";
        # /var/lib/controlroom ($STATE_DIRECTORY).
        StateDirectory = "controlroom";
        StateDirectoryMode = "0700";
        UMask = "0077";
        OOMScoreAdjust = -500;
        LoadCredential = lib.mapAttrsToList (name: file: "${name}:${toString file}") loadedCredentials;

        # Hardening. The server serves HTTP, talks to the agents' and the accounts service's
        # sockets and HTTPS to the identity provider and push services; the only process it starts
        # is systemctl (the agents' VM units, through polkit and D-Bus).
        CapabilityBoundingSet = "";
        AmbientCapabilities = "";
        NoNewPrivileges = true;
        ProtectSystem = "strict";
        ProtectHome = true;
        PrivateTmp = true;
        PrivateDevices = true;
        PrivateIPC = true;
        DevicePolicy = "closed";
        ProtectClock = true;
        ProtectControlGroups = true;
        ProtectHostname = true;
        ProtectKernelLogs = true;
        ProtectKernelModules = true;
        ProtectKernelTunables = true;
        ProtectProc = "invisible";
        ProcSubset = "pid";
        RestrictAddressFamilies = [
          "AF_INET"
          "AF_INET6"
          "AF_UNIX"
        ];
        RestrictNamespaces = true;
        RestrictRealtime = true;
        RestrictSUIDSGID = true;
        LockPersonality = true;
        MemoryDenyWriteExecute = true;
        RemoveIPC = true;
        SystemCallArchitectures = "native";
        SystemCallFilter = [
          "@system-service"
          "~@privileged"
          "~@resources"
        ];
        SystemCallErrorNumber = "EPERM";
      };
    };
  };
}
