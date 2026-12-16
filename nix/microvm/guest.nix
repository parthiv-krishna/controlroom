# The NixOS configuration every agent VM starts from (microvm.nix, cloud-hypervisor; spec §11.1).
# ./agents.nix sets `controlroom.guest.*` from the agent's declaration.
#
# - No NIC: vsock is the only link. controlroom-vmbridge forwards 127.0.0.1:80 (the file routes'
#   hosts resolve there) and 127.0.0.1:3128 (the proxy variables) to the host's vsock port 3128,
#   the agent's egress proxy.
# - The host's /nix/store, read-only over virtiofs, under a writable overlay that is scratch:
#   the guest's Nix database lives on the tmpfs root, so ./agents.nix removes the overlay's image
#   at every start. The guest's nix-daemon substitutes only from the agent's caches, through its
#   routes, and its registry pins `nixpkgs`.
# - Volumes: /home (the agent's home and work) and /var/lib/controlroom (the agent daemon's
#   state, kept apart from what the agent fills). The root is a tmpfs.
# - The agent daemon (`controlroom-agentd`) serves the controller on vsock port 1024, as the user
#   `controlroom`, and runs pi as `agent` (spec §11.1, R14).
# - The user `agent` has passwordless sudo: full control of its VM.
# - The clock follows the host's through ptp_kvm and chrony, without a network.
{
  config,
  lib,
  pkgs,
  ...
}:
let
  cfg = config.controlroom.guest;
  proxy = "http://127.0.0.1:3128";
  notifyFilter = "${dirOf cfg.vsockSocket}/notify.sock";
  json = pkgs.formats.json { };
in
{
  options.controlroom.guest = with lib; {
    name = mkOption {
      type = types.str;
      description = "The agent's name.";
    };
    vmbridge = mkOption {
      type = types.package;
      description = "controlroom-vmbridge.";
    };
    vmnotify = mkOption {
      type = types.package;
      description = "controlroom-vmnotify (on the host, in the VM's unit).";
    };
    agentd = mkOption {
      type = types.package;
      description = "controlroom-agentd.";
    };
    piBundle = mkOption {
      type = types.package;
      description = "The controlroom-pi bundle.";
    };
    memory = mkOption {
      type = types.int;
      description = "RAM in MiB.";
    };
    vcpus = mkOption {
      type = types.int;
      description = "Virtual CPUs.";
    };
    vsockSocket = mkOption {
      type = types.str;
      description = "The host's Unix socket of the VM's vsock (cloud-hypervisor's hybrid vsock).";
    };
    apiSocket = mkOption {
      type = types.str;
      description = "The host's Unix socket of cloud-hypervisor's API.";
    };
    homeSize = mkOption {
      type = types.int;
      description = "The /home volume in MiB.";
    };
    stateSize = mkOption {
      type = types.int;
      description = "The /var/lib/controlroom volume in MiB.";
    };
    storeOverlaySize = mkOption {
      type = types.int;
      description = "The scratch store overlay in MiB.";
    };
    routeHosts = mkOption {
      type = types.listOf types.str;
      default = [ ];
      description = "The file routes' hosts (resolve to the local bridge).";
    };
    substituters = mkOption {
      type = types.listOf types.str;
      default = [ ];
      description = "Binary caches (on route hosts).";
    };
    trustedPublicKeys = mkOption {
      type = types.listOf types.str;
      default = [ ];
      description = "Their keys.";
    };
    nixpkgs = mkOption {
      type = types.nullOr types.raw;
      default = null;
      description = "The nixpkgs flake `nixpkgs` resolves to in the guest's registry.";
    };
    git = {
      name = mkOption {
        type = types.nullOr types.str;
        default = null;
        description = "The agent's git author name.";
      };
      email = mkOption {
        type = types.nullOr types.str;
        default = null;
        description = "The agent's git author email.";
      };
    };
    pi = {
      settings = mkOption {
        type = json.type;
        default = { };
        description = "pi's settings.";
      };
      agentsMd = mkOption {
        type = types.nullOr types.lines;
        default = null;
        description = "pi's AGENTS.md.";
      };
      skills = mkOption {
        type = types.attrsOf types.path;
        default = { };
        description = "pi skills, by name.";
      };
    };
  };

  config = {
    system.stateVersion = lib.trivial.release;
    networking.hostName = cfg.name;

    microvm = {
      hypervisor = "cloud-hypervisor";
      mem = cfg.memory;
      vcpu = cfg.vcpus;
      # No network device: vsock is the only way in or out.
      interfaces = [ ];
      socket = cfg.apiSocket;
      # The CID is the same in every VM: each has its own hybrid vsock socket, which is its
      # identity on the host.
      cloud-hypervisor.extraArgs = [
        "--vsock"
        "cid=3,socket=${cfg.vsockSocket}"
      ];
      # microvm.nix forwards what the guest sends to vsock port 8888 (its service notifications)
      # to the unit's NOTIFY_SOCKET, which takes any message from the unit's processes.
      # controlroom-vmnotify takes that socket's place and passes on READY=1 only (spec §11.1).
      # This runs before microvm.nix starts its forwarder.
      preStart = ''
        if [ -n "''${NOTIFY_SOCKET:-}" ]; then
          ${pkgs.coreutils}/bin/rm -f ${notifyFilter}
          ${cfg.vmnotify}/bin/controlroom-vmnotify --listen ${notifyFilter} --forward "$NOTIFY_SOCKET" &
          for _ in {1..200}; do
            [ -S ${notifyFilter} ] && break
            ${pkgs.coreutils}/bin/sleep 0.05
          done
          [ -S ${notifyFilter} ]
          export NOTIFY_SOCKET=${notifyFilter}
        fi
      '';
      shares = [
        {
          tag = "ro-store";
          source = "/nix/store";
          mountPoint = "/nix/.ro-store";
          proto = "virtiofs";
          # virtiofsd --readonly: the guest can't write to the host's store.
          readOnly = true;
        }
      ];
      # microvm.nix runs virtiofsd as root; it confines itself to the shared directory in its
      # own namespaces (pivot_root), under seccomp. These are its defaults, pinned.
      virtiofsd.extraArgs = [
        "--sandbox=namespace"
        "--seccomp=kill"
      ];
      writableStoreOverlay = "/nix/.rw-store";
      volumes = [
        {
          image = "volumes/nix-store-overlay.img";
          mountPoint = "/nix/.rw-store";
          size = cfg.storeOverlaySize;
        }
        {
          image = "volumes/home.img";
          label = "home";
          mountPoint = "/home";
          size = cfg.homeSize;
        }
        {
          image = "volumes/state.img";
          label = "controlroom";
          mountPoint = "/var/lib/controlroom";
          size = cfg.stateSize;
        }
      ];
    };
    # Mounted before activation creates the agent's home on it.
    fileSystems."/home".neededForBoot = true;

    networking = {
      useDHCP = false;
      firewall.enable = false;
      hosts."127.0.0.1" = cfg.routeHosts;
    };

    users.users.agent = {
      isNormalUser = true;
      extraGroups = [ "wheel" ];
    };
    security.sudo.wheelNeedsPassword = false;
    # The guest agent daemon's user and state.
    users.users.controlroom = {
      isSystemUser = true;
      group = "controlroom";
    };
    users.groups.controlroom = { };
    systemd.tmpfiles.rules = [
      "d /var/lib/controlroom 0700 controlroom controlroom -"
      "d /home/agent/work 0755 agent users -"
    ];

    # The guest's clock: the host's through the KVM PTP clock, stepped whenever it is off by
    # more than a second (after a stop, or a host suspend).
    boot.kernelModules = [ "ptp_kvm" ];
    services.chrony = {
      enable = true;
      servers = [ ];
      enableRTCTrimming = false;
      makestep.enable = false;
      extraConfig = ''
        refclock PHC /dev/ptp0 poll 2 dpoll -2 offset 0
        makestep 1 -1
      '';
    };

    environment.systemPackages = [
      pkgs.git
      pkgs.curl
      cfg.piBundle
      cfg.agentd
    ];
    environment.variables = {
      http_proxy = proxy;
      https_proxy = proxy;
      HTTP_PROXY = proxy;
      HTTPS_PROXY = proxy;
      # Node (pi) uses the proxy variables only when asked to.
      NODE_USE_ENV_PROXY = "1";
    };
    environment.etc = {
      gitconfig = lib.mkIf (cfg.git.name != null) {
        text = ''
          [user]
            name = ${cfg.git.name}
            email = ${cfg.git.email}
        '';
      };
      # The agent daemon's directories, for its CLI as `controlroom` (`ctl`, `doctor`).
      "controlroom-agentd/agentd.toml".text = ''
        state_dir = "/var/lib/controlroom"
        config_dir = "/etc/controlroom-agentd"
        socket = "/run/controlroom/agentd.sock"
      '';
      # The agent's pi configuration, for the agent daemon to put into pi's agent dir.
      "controlroom/pi/settings.json".source = json.generate "settings.json" cfg.pi.settings;
      "controlroom/pi/AGENTS.md" = lib.mkIf (cfg.pi.agentsMd != null) { text = cfg.pi.agentsMd; };
    }
    // lib.mapAttrs' (
      name: path: lib.nameValuePair "controlroom/pi/skills/${name}" { source = path; }
    ) cfg.pi.skills;

    nix = {
      settings = {
        experimental-features = [
          "nix-command"
          "flakes"
        ];
        # Only the agent's own caches (routes): the default cache is unreachable here, and nix
        # would retry it on every substitution.
        substituters = lib.mkForce cfg.substituters;
        trusted-public-keys = lib.mkForce cfg.trustedPublicKeys;
        # No global registry download: `nixpkgs` is pinned below.
        flake-registry = "";
        connect-timeout = 5;
      };
      # A locked path flake already in the (shared) store: no fetch, no copy.
      registry = lib.mkIf (cfg.nixpkgs != null) { nixpkgs.flake = cfg.nixpkgs; };
      # Collecting garbage in the overlay would whiteout paths of the shared lower store.
      gc.automatic = false;
    };
    systemd.services.nix-daemon.environment = {
      http_proxy = proxy;
      https_proxy = proxy;
    };

    # The agent daemon (spec §6, §11.1). It runs as `controlroom` with ambient CAP_SETUID and
    # CAP_SETGID, only to start pi and the user's terminals as `agent` through setpriv, which
    # drops every capability, and CAP_KILL, which its supervisors inherit to stop what they
    # started as `agent` (a session's pi, a terminal's shell).
    # No NoNewPrivileges (nor the options implying it): pi keeps the agent's sudo. Detached
    # supervisors outlive restarts (KillMode=process): the next daemon reconnects to them.
    systemd.services.controlroom-agentd = {
      description = "controlroom agent daemon";
      wantedBy = [ "multi-user.target" ];
      after = [ "local-fs.target" ];
      path = [
        cfg.piBundle
        pkgs.bashInteractive
        pkgs.util-linux
      ];
      environment = {
        # The models helper (Node) runs as the daemon's user, without its capabilities.
        HOME = "/var/lib/controlroom";
        # pi fetches nothing of its own (catalog, updates, telemetry): its only traffic is the
        # model requests on the agent's routes.
        PI_OFFLINE = "1";
        PI_SKIP_VERSION_CHECK = "1";
        PI_TELEMETRY = "0";
      };
      serviceConfig = {
        ExecStart = lib.concatStringsSep " " [
          "${cfg.agentd}/bin/controlroom-agentd serve"
          "--vsock-port 1024"
          "--agent-user agent"
          "--setpriv ${pkgs.util-linux}/bin/setpriv"
          "--models-helper ${cfg.piBundle}/bin/controlroom-pi-models"
        ];
        User = "controlroom";
        Group = "controlroom";
        AmbientCapabilities = [
          "CAP_KILL"
          "CAP_SETUID"
          "CAP_SETGID"
        ];
        StateDirectory = "controlroom";
        StateDirectoryMode = "0700";
        ConfigurationDirectory = "controlroom-agentd";
        # The agent sockets and history exports: reachable by `agent`.
        RuntimeDirectory = "controlroom";
        RuntimeDirectoryMode = "0755";
        RuntimeDirectoryPreserve = true;
        KillMode = "process";
        Restart = "always";
        RestartSec = "1s";
      };
    };

    # The guest end of the egress proxy.
    systemd.services.controlroom-vmbridge = {
      description = "controlroom egress bridge (127.0.0.1:80 and :3128 to the host's egress proxy)";
      wantedBy = [ "multi-user.target" ];
      serviceConfig = {
        DynamicUser = true;
        AmbientCapabilities = [ "CAP_NET_BIND_SERVICE" ];
        CapabilityBoundingSet = [ "CAP_NET_BIND_SERVICE" ];
        ExecStart = "${cfg.vmbridge}/bin/controlroom-vmbridge --listen 127.0.0.1:80 --listen 127.0.0.1:3128";
        Restart = "always";
        RestartSec = "1s";
      };
    };
  };
}
