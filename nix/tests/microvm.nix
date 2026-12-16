# Agents as microVMs in a NixOS VM test (nested KVM): services.controlroom.agents
# (../microvm/agents.nix on microvm.nix's host module) with its egress, polkit and manifest.
#
# `host` stands in for the controlroom server. It declares two agents: `agent-alpha`, whose VM
# the test boots, and `agent-beta`, whose egress runs only to show the agents are kept apart.
# Next to them run the mocks: the fixture tool's mock model (requires the account's token), a
# mock forge (requires the forge token), a mock HTTP API (requires its key), nix-serve with
# `hello` (a binary cache), a "public" site on the test LAN (the internet here: alpha's denied
# networks leave the LAN out), and a stand-in for the accounts service's credentials socket.
# The guest is driven through a test-only command channel on vsock (./microvm-exec.py), not
# part of the product. The script (./microvm.py) prints `MEASURE <name> <value>` lines.
#
# Not part of `nix flake check` (minutes, nested KVM):
#
#   nix build -L .#microvm-test
#   nix build .#microvm-test.driver -o driver && driver/bin/nixos-test-driver   # iterate
{
  pkgs,
  # The flake's nixpkgs input (the guest's `nixpkgs`, whose `hello` the cache serves).
  nixpkgs,
  agentsModule,
  # microvm.nix's host module.
  microvmHost,
  # services.controlroom.agentHost's packages.
  agentHost,
  rust,
}:
let
  inherit (pkgs) lib;
  hello = nixpkgs.legacyPackages.${pkgs.stdenv.hostPlatform.system}.hello;

  cacheKeys = pkgs.runCommand "microvm-test-cache-keys" { } ''
    mkdir $out
    export NIX_STATE_DIR=$TMPDIR/state
    ${pkgs.nix}/bin/nix-store --generate-binary-cache-key cache.internal-1 $out/secret $out/public
  '';

  python = name: file: pkgs.writers.writePython3Bin name { flakeIgnore = [ "E501" ]; } (builtins.readFile file);
  mocks = python "microvm-mocks" ./microvm-mocks.py;
  exec = python "microvm-exec" ./microvm-exec.py;

  mockService = description: command: {
    inherit description;
    serviceConfig = {
      ExecStart = command;
      Restart = "on-failure";
    };
  };

  # Test-only: the command channel into the guest, on the guest agent daemon's port.
  execModule = {
    systemd.services.microvm-test-exec = {
      description = "test-only command channel (vsock port 1024)";
      wantedBy = [ "multi-user.target" ];
      path = [ pkgs.bash ];
      environment.HOME = "/home/agent";
      serviceConfig = {
        User = "agent";
        Group = "users";
        WorkingDirectory = "/home/agent";
        ExecStart = "${exec}/bin/microvm-exec serve 1024";
        Restart = "always";
      };
    };
  };
in
pkgs.testers.runNixOSTest {
  name = "controlroom-microvm";

  nodes.host =
    { config, ... }:
    let
      lan = config.networking.primaryIPAddress;
    in
    {
      imports = [
        microvmHost
        agentsModule
      ];

      virtualisation = {
        cores = 4;
        memorySize = 6144;
        diskSize = 4096;
        # Nested KVM for cloud-hypervisor.
        qemu.options = [ "-cpu max" ];
        # The agents' volumes on btrfs (a subvolume per agent).
        emptyDiskImages = [ 8192 ];
        fileSystems."/var/lib/microvms" = {
          device = "/dev/vdb";
          fsType = "btrfs";
          autoFormat = true;
        };
        # `hello` in the host's store and Nix database, for nix-serve.
        additionalPaths = [ hello ];
      };
      boot.supportedFilesystems = [ "btrfs" ];
      # The guests' PTP clock (ptp_kvm) needs a TSC clocksource on its KVM host.
      boot.kernelParams = [
        "clocksource=tsc"
        "tsc=reliable"
      ];

      networking.hosts = {
        ${lan} = [
          "public.example.com"
          "blocked.example.com"
        ];
        "127.0.0.1" = [ "loopback.example.com" ];
      };

      users.users.controlroom = {
        isSystemUser = true;
        group = "controlroom";
      };
      users.groups.controlroom = { };

      environment.systemPackages = [
        exec
        pkgs.acl
        pkgs.btrfs-progs
        pkgs.cloud-hypervisor
        pkgs.curl
        pkgs.socat
      ];

      services.controlroom.agentHost = agentHost // {
        controllerUser = "controlroom";
      };

      services.controlroom.agents.agent-alpha = {
        memory = 2048;
        vcpus = 2;
        homeSize = 1024;
        stateSize = 256;
        storeOverlaySize = 2048;
        models.accounts = [
          "mock"
          "expired"
        ];
        forge = {
          upstream = "http://127.0.0.1:3000";
          secretFile = "/run/secrets/forge-token";
          allow = [ "GET /api/v1/**" ];
          gitName = "agent-alpha";
          gitEmail = "agent-alpha@example.com";
        };
        routes = {
          api = {
            upstream = "http://127.0.0.1:3100";
            methods = [ "GET" ];
            allow = [ "GET /api/v1/query" ];
            secretFile = "/run/secrets/api-key";
            header = "x-api-key";
            format = "{}";
          };
          cache = {
            upstream = "http://127.0.0.1:5000";
            methods = [
              "GET"
              "HEAD"
            ];
          };
        };
        egress = {
          allow = [
            "public.example.com:8443"
            "loopback.example.com:4000"
          ];
          # The defaults but 192.168.0.0/16: the test LAN plays the internet here.
          denyNetworks = [
            "0.0.0.0/8"
            "10.0.0.0/8"
            "100.64.0.0/10"
            "127.0.0.0/8"
            "169.254.0.0/16"
            "172.16.0.0/12"
            "224.0.0.0/4"
            "::/128"
            "::1/128"
            "fc00::/7"
            "fe80::/10"
            "ff00::/8"
          ];
        };
        substituters = [ "http://cache.internal" ];
        trustedPublicKeys = [ (lib.fileContents "${cacheKeys}/public") ];
        inherit nixpkgs;
        packages = [
          pkgs.socat
          pkgs.chrony
        ];
        modules = [ execModule ];
        pi = {
          settings.defaultProvider = "mock";
          agentsMd = "Work in ~/work.";
        };
      };

      # Declared for its egress: never booted here.
      services.controlroom.agents.agent-beta = {
        routes.api = {
          upstream = "http://127.0.0.1:3100";
          allow = [ "GET /api/v1/query" ];
          secretFile = "/run/secrets/beta-key";
          header = "x-api-key";
          format = "{}";
        };
      };

      services.nix-serve = {
        enable = true;
        bindAddress = "127.0.0.1";
        port = 5000;
        secretKeyFile = "${cacheKeys}/secret";
      };

      # Started by the script once it has written the secrets.
      systemd.services = {
        mock-model = mockService "mock model (requires the account's token)" "${rust.binaries}/bin/controlroom-fixture-tool mock-model --listen 127.0.0.1:4000 --api-key-file /run/secrets/model-key";
        mock-forge = mockService "mock forge (requires the forge token)" "${mocks}/bin/microvm-mocks forge 127.0.0.1 3000";
        mock-http-api = mockService "mock HTTP API (requires its key)" "${mocks}/bin/microvm-mocks http-api 127.0.0.1 3100";
        mock-public = mockService "a public site" "${mocks}/bin/microvm-mocks public ${lan} 8443";
        fake-accounts = {
          description = "stand-in for the accounts service's credentials socket";
          serviceConfig = {
            ExecStart = "${mocks}/bin/microvm-mocks accounts ${config.services.controlroom.agentHost.accountsSocket} /etc/controlroom/agents.json";
            Group = "controlroom-credentials";
            RuntimeDirectory = "controlroom-accounts";
            RuntimeDirectoryMode = "0750";
          };
        };
      };
    };

  testScript = builtins.readFile ./microvm.py;
  meta.timeout = 3600;
}
