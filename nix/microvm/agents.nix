# services.controlroom.agents.<name>: agents as declarative microVMs (spec §11, §14.1).
#
# Each declared agent becomes:
#
# - a microvm.nix VM `microvm.vms.<name>` (cloud-hypervisor, no NIC, ./guest.nix plus the
#   agent's own modules and packages), run by `microvm@<name>`, never restarted by a switch;
# - its egress proxy `controlroom-egress-<name>` (user `cr-egress-<name>`), configured by a
#   generated JSON file, with its file routes' secrets as systemd credentials;
# - an entry in the manifest /etc/controlroom/agents.json (spec §14.2), which is how controlroom
#   discovers agents: it never creates VMs.
#
# Permissions (spec §14.1): /run/controlroom-agents/<name> holds cloud-hypervisor's sockets and
# the egress listener. Its search permission is for cloud-hypervisor (`microvm`), the
# controller's group `controlroom-agents` and the agent's egress user only. The guest's vsock
# socket is for the controller's group, the API socket for `microvm` alone, and the egress
# listener for `microvm` alone (it is in the egress user's group). polkit lets the controller's
# user start, stop and restart the declared agents' `microvm@` units, and nothing else. Of the
# guest's service notifications, only READY=1 reaches its unit (controlroom-vmnotify, ./guest.nix).
#
# Part of `services.controlroom` (../module.nix); needs microvm.nix's host module
# (`microvm.nixosModules.host`; the flake's `nixosModules.default` imports both). The
# controller's user is `controlroom`; the accounts service serves the egress processes on
# `agentHost.accountsSocket`. Each VM runs the agent daemon (./guest.nix).
{
  config,
  lib,
  pkgs,
  ...
}:
let
  cfg = config.services.controlroom;
  host = cfg.agentHost;
  json = pkgs.formats.json { };
  inherit (config.microvm) stateDir;

  runtimeRoot = "/run/controlroom-agents";
  logRoot = "/var/log/controlroom-egress";
  # The controller's group: the agents' vsock sockets and egress logs.
  agentsGroup = "controlroom-agents";
  # The egress users: the accounts service's credentials socket.
  credentialsGroup = "controlroom-credentials";
  # The controller's user (../module.nix).
  controllerUser = "controlroom";

  egressUser = name: "cr-egress-${name}";
  egressUnit = name: "controlroom-egress-${name}";
  runtimeDir = name: "${runtimeRoot}/${name}";
  vsockSocket = name: "${runtimeDir name}/vsock.sock";
  logFile = name: "${logRoot}/${name}/egress.jsonl";
  credential = name: route: "/run/credentials/${egressUnit name}.service/${route}";

  names = lib.attrNames cfg.agents;

  routeOptions =
    { name, ... }:
    {
      options = with lib; {
        host = mkOption {
          type = types.str;
          default = "${name}.internal";
          defaultText = literalExpression ''"<name>.internal"'';
          description = "The virtual host the agent addresses (served by its egress).";
        };
        upstream = mkOption {
          type = types.str;
          description = "Where the route goes: http(s)://host[:port], optionally with a base path.";
          example = "https://forge.example.com";
        };
        methods = mkOption {
          type = types.nullOr (types.listOf types.str);
          default = null;
          description = "Methods allowed (all when null), e.g. [ \"GET\" \"HEAD\" ] for read-only.";
        };
        allow = mkOption {
          type = types.listOf types.str;
          default = [ ];
          description = ''
            `METHOD /path-glob` rules (`*` one segment or part of one, `**` any number),
            default-deny when given; required with `secretFile`. Matched on the normalized path.
          '';
          example = [
            "GET /api/v1/**"
            "POST /api/v1/repos/*/*/pulls"
          ];
        };
        secretFile = mkOption {
          type = types.nullOr types.str;
          default = null;
          description = ''
            A root-only file (never in the store) with the secret the egress sets on every request
            of the route. `systemctl reload controlroom-egress-<agent>` reads it again.
          '';
        };
        header = mkOption {
          type = types.str;
          default = "authorization";
          description = "The header carrying the secret.";
        };
        format = mkOption {
          type = types.str;
          default = "Bearer {}";
          description = "The header's value, `{}` standing for the secret.";
        };
      };
    };

  forgeModule = {
    imports = [ routeOptions ];
    options = with lib; {
      gitName = mkOption {
        type = types.str;
        description = "The agent's git author name.";
      };
      gitEmail = mkOption {
        type = types.str;
        description = "The agent's git author email.";
      };
    };
    config = {
      host = lib.mkDefault "forge.internal";
      format = lib.mkDefault "token {}";
    };
  };

  agentModule = {
    options = with lib; {
      memory = mkOption {
        type = types.ints.positive;
        default = 2048;
        description = "RAM in MiB (about 280 MiB per concurrent pi session, plus the guest's base).";
      };
      vcpus = mkOption {
        type = types.ints.positive;
        default = 2;
        description = "Virtual CPUs.";
      };
      homeSize = mkOption {
        type = types.ints.positive;
        default = 16384;
        description = "The /home volume in MiB.";
      };
      stateSize = mkOption {
        type = types.ints.positive;
        default = 1024;
        description = "The /var/lib/controlroom volume (the guest agent daemon's state) in MiB.";
      };
      storeOverlaySize = mkOption {
        type = types.ints.positive;
        default = 8192;
        description = "The scratch store overlay (recreated at every start) in MiB.";
      };
      autostart = mkOption {
        type = types.bool;
        default = false;
        description = "Start with the host (default off: controlroom starts it when something needs it).";
      };
      idleStop = mkOption {
        type = types.nullOr types.ints.unsigned;
        default = 30;
        description = ''
          Minutes without work after which controlroom stops the agent's VM to free its memory
          (it sleeps, and anything addressed to it starts it again); `null` or 0: never.
        '';
      };
      access = {
        users = mkOption {
          type = types.listOf types.nonEmptyStr;
          default = [ ];
          description = "OIDC subjects who may use the agent: all of it (its sessions, schedules, terminals, egress log and lifecycle, and so its credentials' capabilities).";
        };
        groups = mkOption {
          type = types.listOf types.nonEmptyStr;
          default = [ ];
          description = "OIDC groups whose members may use the agent (sign-ins then ask the identity provider for the user's groups). With neither `users` nor `groups`, only admins may; an admin isn't a member of a listed agent unless listed.";
        };
      };
      models.accounts = mkOption {
        type = types.listOf (types.strMatching "[a-z0-9]([a-z0-9-]{0,61}[a-z0-9])?");
        default = [ ];
        description = "The model accounts the agent may use, each served at `<account>.models.internal`.";
      };
      routes = mkOption {
        type = types.attrsOf (types.submodule routeOptions);
        default = { };
        description = "File routes (declared HTTP APIs, binary caches), by name.";
      };
      forge = mkOption {
        type = types.nullOr (types.submodule forgeModule);
        default = null;
        description = "The agent's forge account: a route at `forge.internal` and its git identity.";
      };
      egress = {
        allow = mkOption {
          type = types.listOf types.str;
          default = [ ];
          description = "`host[:port]` patterns the agent may CONNECT to (port 443 by default; `*.` for subdomains).";
        };
        denyNetworks = mkOption {
          type = types.nullOr (types.listOf types.str);
          default = null;
          description = "Networks no allowlist opens (null: the egress's defaults: loopback, private, link-local, CGNAT, ULA, multicast, reserved and the like). The host's own addresses are refused regardless.";
        };
      };
      substituters = mkOption {
        type = types.listOf types.str;
        default = [ ];
        description = "The guest's binary caches (on route hosts).";
        example = [ "http://cache.internal" ];
      };
      trustedPublicKeys = mkOption {
        type = types.listOf types.str;
        default = [ ];
        description = "The caches' keys.";
      };
      nixpkgs = mkOption {
        type = types.nullOr types.raw;
        default = null;
        description = "The nixpkgs flake `nixpkgs` means in the guest's registry.";
      };
      packages = mkOption {
        type = types.listOf types.package;
        default = [ ];
        description = "Guest packages.";
      };
      modules = mkOption {
        type = types.listOf types.deferredModule;
        default = [ ];
        description = "Extra guest NixOS modules.";
      };
      pi = {
        settings = mkOption {
          type = json.type;
          default = { };
          description = "pi's settings for the agent.";
        };
        agentsMd = mkOption {
          type = types.nullOr types.lines;
          default = null;
          description = "pi's AGENTS.md for the agent.";
        };
        skills = mkOption {
          type = types.attrsOf types.path;
          default = { };
          description = "pi skills (directories with a SKILL.md), by name.";
        };
      };
    };
  };

  # The file routes of an agent: its routes and its forge.
  routesOf =
    agent:
    agent.routes
    // lib.optionalAttrs (agent.forge != null) {
      forge = removeAttrs agent.forge [
        "gitName"
        "gitEmail"
      ];
    };

  secretRoutes = agent: lib.filterAttrs (_: route: route.secretFile != null) (routesOf agent);

  egressConfig =
    name: agent:
    json.generate "controlroom-egress-${name}.json" (
      {
        agent = name;
        listen = "${vsockSocket name}_3128";
        log.path = logFile name;
        routes = lib.mapAttrsToList (
          route: r:
          {
            name = route;
            inherit (r) host upstream allow;
          }
          // lib.optionalAttrs (r.methods != null) { inherit (r) methods; }
          // lib.optionalAttrs (r.secretFile != null) {
            secret = {
              file = credential name route;
              inherit (r) header format;
            };
          }
        ) (routesOf agent);
        accounts = {
          socket = host.accountsSocket;
          names = agent.models.accounts;
        };
        policy = {
          kind = "allowlist";
          hosts = agent.egress.allow;
        };
      }
      // lib.optionalAttrs (agent.egress.denyNetworks != null) {
        deny_networks = agent.egress.denyNetworks;
      }
    );

  guestConfig = name: agent: {
    imports = [ ./guest.nix ] ++ agent.modules;
    environment.systemPackages = agent.packages;
    controlroom.guest = {
      inherit name;
      inherit (host)
      vmbridge
      vmnotify
      agentd
      piBundle
      ;
      inherit (agent)
        memory
        vcpus
        homeSize
        stateSize
        storeOverlaySize
        substituters
        trustedPublicKeys
        nixpkgs
        pi
        ;
      vsockSocket = vsockSocket name;
      apiSocket = "${runtimeDir name}/api.sock";
      routeHosts = lib.mapAttrsToList (_: r: r.host) (routesOf agent);
      git = lib.mkIf (agent.forge != null) {
        name = agent.forge.gitName;
        email = agent.forge.gitEmail;
      };
    };
  };

  manifest = json.generate "agents.json" {
    version = 1;
    agents = lib.mapAttrsToList (name: agent: {
      inherit name;
      inherit (agent) memory vcpus;
      vm_unit = "microvm@${name}.service";
      # microvm.nix's links of the VM (`current`: declared, `booted`: running), readable by
      # everyone: the controller restarts an agent whose configuration changed.
      vm_state_dir = "${stateDir}/${name}";
      egress_unit = "${egressUnit name}.service";
      egress_user = egressUser name;
      vsock_socket = vsockSocket name;
      egress_log = logFile name;
      routes = lib.mapAttrsToList (route: r: {
        name = route;
        inherit (r) host;
      }) (routesOf agent);
      accounts = agent.models.accounts;
      egress_allow = agent.egress.allow;
      idle_stop_s = if agent.idleStop == null || agent.idleStop == 0 then null else agent.idleStop * 60;
      access = { inherit (agent.access) users groups; };
    }) cfg.agents;
  };

  # The volumes (home, state, scratch store overlay) live in `volumes/`, a btrfs subvolume when
  # the state directory is on btrfs: a snapshot of the agent is one subvolume snapshot
  # (microvm.nix makes the images NOCOW, so they can't be reflinked one by one). The overlay is
  # scratch: removed here, recreated by microvm.nix's runner (see ./guest.nix).
  prepareVolumes =
    name:
    pkgs.writeShellScript "controlroom-agent-volumes-${name}" ''
      dir=${stateDir}/${name}/volumes
      ${pkgs.coreutils}/bin/rm -f "$dir/nix-store-overlay.img"
      [ -e "$dir" ] && exit 0
      if [ "$(${pkgs.coreutils}/bin/stat -f -c %T ${stateDir})" = btrfs ]; then
        ${pkgs.btrfs-progs}/bin/btrfs subvolume create "$dir"
      else
        ${pkgs.coreutils}/bin/mkdir "$dir"
      fi
      ${pkgs.coreutils}/bin/chown microvm:kvm "$dir"
      ${pkgs.coreutils}/bin/chmod 0770 "$dir"
    '';

  # cloud-hypervisor creates its sockets for its own user; once the guest is up, the vsock
  # socket opens to the controller's group and the API socket stays owner-only.
  openVsock =
    name:
    pkgs.writeShellScript "controlroom-agent-sockets-${name}" ''
      ${pkgs.coreutils}/bin/chgrp ${agentsGroup} ${vsockSocket name}
      ${pkgs.coreutils}/bin/chmod 0660 ${vsockSocket name}
      ${pkgs.coreutils}/bin/chmod 0600 ${runtimeDir name}/api.sock
    '';
in
{
  options.services.controlroom = with lib; {
    agentHost = {
      egress = mkOption {
        type = types.package;
        description = "controlroom-egress.";
      };
      vmbridge = mkOption {
        type = types.package;
        description = "controlroom-vmbridge (in every agent VM).";
      };
      vmnotify = mkOption {
        type = types.package;
        description = "controlroom-vmnotify (in every agent VM's unit: the guest's service notifications, filtered).";
      };
      agentd = mkOption {
        type = types.package;
        description = "controlroom-agentd (in every agent VM: the agent daemon).";
      };
      piBundle = mkOption {
        type = types.package;
        description = "The controlroom-pi bundle (in every agent VM: pi, @controlroom/pi, the models helper).";
      };
      accountsSocket = mkOption {
        type = types.str;
        readOnly = true;
        default = "/run/controlroom-accounts/credentials.sock";
        description = "The accounts service's credentials socket (group controlroom-credentials).";
      };
      manifest = mkOption {
        type = types.path;
        readOnly = true;
        default = manifest;
        defaultText = literalMD "the generated manifest";
        description = "The agent manifest (also /etc/controlroom/agents.json).";
      };
    };
    agents = mkOption {
      type = types.attrsOf (types.submodule agentModule);
      default = { };
      description = "Agents, each a microVM, by name (`^[a-z][a-z0-9-]{0,20}$`).";
    };
  };

  config = lib.mkIf (cfg.agents != { }) {
    assertions =
      map (name: {
        assertion = builtins.match "[a-z][a-z0-9-]{0,20}" name != null;
        message = "services.controlroom.agents.${name}: names match ^[a-z][a-z0-9-]{0,20}$ (they become user names)";
      }) names
      ++ lib.concatLists (
        lib.mapAttrsToList (
          name: agent:
          [
            {
              assertion = agent.forge == null || !(agent.routes ? forge);
              message = "services.controlroom.agents.${name}: `forge` and `routes.forge` are the same route";
            }
          ]
          ++ lib.mapAttrsToList (route: r: {
            assertion =
              r.secretFile == null || (r.allow != [ ] && !lib.hasPrefix builtins.storeDir r.secretFile);
            message = "services.controlroom.agents.${name}: route ${route} has a secret, so it needs `allow` rules and a secretFile outside the store";
          }) (routesOf agent)
        ) cfg.agents
      );

    users.groups = {
      ${agentsGroup} = { };
      ${credentialsGroup} = { };
    }
    // lib.genAttrs (map egressUser names) (_: { });
    users.users =
      lib.genAttrs (map egressUser names) (user: {
        isSystemUser = true;
        group = user;
        extraGroups = [ credentialsGroup ];
      })
      # cloud-hypervisor reaches each egress listener through its egress user's group.
      // {
        microvm.extraGroups = map egressUser names;
        ${controllerUser}.extraGroups = [ agentsGroup ];
      };

    environment.etc."controlroom/agents.json".source = manifest;

    systemd.tmpfiles.rules = [
      "d ${runtimeRoot} 0755 root root -"
      "d ${logRoot} 0755 root root -"
    ]
    ++ lib.concatMap (name: [
      "d ${runtimeDir name} 1710 microvm ${agentsGroup} -"
      "a+ ${runtimeDir name} - - - - user:${egressUser name}:rwx,mask::rwx"
      "d ${logRoot}/${name} 2750 ${egressUser name} ${agentsGroup} -"
    ]) names;

    microvm.vms = lib.mapAttrs (name: agent: {
      inherit (agent) autostart;
      # A host switch never kills a running agent; the controller restarts it at a safe point.
      restartIfChanged = false;
      config = guestConfig name agent;
    }) cfg.agents;

    systemd.services = lib.mkMerge (
      lib.mapAttrsToList (name: agent: {
        "microvm@${name}" = {
          wants = [ "${egressUnit name}.service" ];
          after = [ "${egressUnit name}.service" ];
          serviceConfig = {
            ExecStartPre = [ "+${prepareVolumes name}" ];
            # Type=notify: runs once the guest's systemd is up.
            ExecStartPost = [ "+${openVsock name}" ];
            # cloud-hypervisor's sockets are owner-only from the start; ExecStartPost opens the
            # vsock socket to the controller's group.
            UMask = "0077";
            MemoryMax = "${toString (agent.memory + 512)}M";
            TasksMax = 256 + 8 * agent.vcpus;
            LimitNOFILE = 65536;
          };
        };
        "microvm-virtiofsd@${name}".serviceConfig = {
          MemoryMax = "1G";
          TasksMax = 512;
        };
        ${egressUnit name} = {
          description = "controlroom egress proxy of agent ${name}";
          after = [ "systemd-tmpfiles-setup.service" ];
          serviceConfig = {
            User = egressUser name;
            Group = egressUser name;
            ExecStart = "${host.egress}/bin/controlroom-egress --config ${egressConfig name agent}";
            # Rotated secrets: the credentials are copied again, then the proxy reads them.
            ExecReload = "${pkgs.coreutils}/bin/kill -HUP $MAINPID";
            RefreshOnReload = "credentials";
            LoadCredential = lib.mapAttrsToList (route: r: "${route}:${r.secretFile}") (secretRoutes agent);
            Restart = "always";
            RestartSec = "1s";
            MemoryMax = "256M";
            TasksMax = 64;
            LimitNOFILE = 4096;
            UMask = "0027";
            ReadWritePaths = [
              (runtimeDir name)
              "${logRoot}/${name}"
            ];
            CapabilityBoundingSet = "";
            NoNewPrivileges = true;
            ProtectSystem = "strict";
            ProtectHome = true;
            PrivateTmp = true;
            PrivateDevices = true;
            ProtectKernelTunables = true;
            ProtectKernelModules = true;
            ProtectKernelLogs = true;
            ProtectControlGroups = true;
            ProtectClock = true;
            ProtectHostname = true;
            ProtectProc = "invisible";
            RestrictAddressFamilies = [
              "AF_UNIX"
              "AF_INET"
              "AF_INET6"
              # getifaddrs: this host's addresses, which no tunnel may dial.
              "AF_NETLINK"
            ];
            RestrictNamespaces = true;
            RestrictRealtime = true;
            RestrictSUIDSGID = true;
            LockPersonality = true;
            MemoryDenyWriteExecute = true;
            SystemCallArchitectures = "native";
            SystemCallFilter = [ "@system-service" ];
          };
        };
      }) cfg.agents
    );

    security.polkit.enable = true;
    security.polkit.extraConfig = ''
      // controlroom starts, stops and restarts its declared agents' VMs, and nothing else.
      polkit.addRule(function (action, subject) {
        var units = ${builtins.toJSON (map (name: "microvm@${name}.service") names)};
        if (action.id == "org.freedesktop.systemd1.manage-units"
            && subject.user == ${builtins.toJSON controllerUser}
            && units.indexOf(action.lookup("unit")) >= 0
            && ["start", "stop", "restart"].indexOf(action.lookup("verb")) >= 0) {
          return polkit.Result.YES;
        }
      });
    '';
  };
}
