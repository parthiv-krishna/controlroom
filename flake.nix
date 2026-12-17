{
  description = "controlroom: supervise pi coding-agent sessions";

  inputs = {
    nixpkgs.url = "github:NixOS/nixpkgs/nixos-unstable";
    crane.url = "github:ipetkov/crane";
    rust-overlay = {
      url = "github:oxalica/rust-overlay";
      inputs.nixpkgs.follows = "nixpkgs";
    };
    # Agents as microVMs (nix/microvm).
    microvm = {
      url = "github:astro/microvm.nix";
      inputs.nixpkgs.follows = "nixpkgs";
    };
  };

  outputs =
    {
      self,
      nixpkgs,
      crane,
      rust-overlay,
      microvm,
    }:
    let
      systems = [
        "x86_64-linux"
        "aarch64-linux"
      ];
      forAllSystems =
        f:
        nixpkgs.lib.genAttrs systems (
          system:
          f (
            import nixpkgs {
              inherit system;
              overlays = [ rust-overlay.overlays.default ];
            }
          )
        );
      webFor = pkgs: import ./nix/web.nix { inherit pkgs; };
      piFor = pkgs: import ./nix/pi.nix { inherit pkgs; };
      extensionFor = pkgs: import ./nix/extension.nix { inherit pkgs; };
      # services.controlroom.agentHost's packages (the agents' egress and VMs).
      agentHostFor = pkgs: {
        egress = (rustFor pkgs).controlroomEgress;
        vmbridge = (rustFor pkgs).controlroomVmbridge;
        vmnotify = (rustFor pkgs).controlroomVmnotify;
        agentd = (rustFor pkgs).controlroomAgentd;
        piBundle = (piFor pkgs).bundle;
      };
      # services.controlroom.accounts's packages.
      accountsFor = pkgs: {
        package = (rustFor pkgs).controlroomAccounts;
        piBundle = (piFor pkgs).bundle;
      };
      # The microVM tests' inputs.
      microvmFor = pkgs: {
        inherit nixpkgs;
        microvmHost = microvm.nixosModules.host;
        agentHost = agentHostFor pkgs;
      };
      e2eFor =
        pkgs:
        import ./nix/tests/e2e.nix {
          inherit pkgs;
          inherit (microvmFor pkgs) microvmHost agentHost;
          module = ./nix/module.nix;
          rust = rustFor pkgs;
          web = webFor pkgs;
          accounts = accountsFor pkgs;
        };
      rustFor =
        pkgs:
        import ./nix/rust.nix {
          inherit pkgs crane;
          webDist = (webFor pkgs).dist;
        };
    in
    {
      # services.controlroom: the web server with the controller, the accounts service and the
      # agents (microvm.nix's host module), the packages defaulting to this flake's own.
      nixosModules.default =
        { lib, pkgs, ... }:
        let
          packages = self.packages.${pkgs.stdenv.hostPlatform.system};
        in
        {
          imports = [
            microvm.nixosModules.host
            ./nix/module.nix
          ];
          services.controlroom = {
            package = lib.mkDefault packages.controlroom-web;
            accounts = {
              package = lib.mkDefault packages.controlroom-accounts;
              piBundle = lib.mkDefault packages.controlroom-pi;
            };
            agentHost = {
              egress = lib.mkDefault packages.controlroom-egress;
              vmbridge = lib.mkDefault packages.controlroom-vmbridge;
              vmnotify = lib.mkDefault packages.controlroom-vmnotify;
              agentd = lib.mkDefault packages.controlroom-agentd;
              piBundle = lib.mkDefault packages.controlroom-pi;
            };
          };
        };

      packages = forAllSystems (
        pkgs:
        let
          rust = rustFor pkgs;
          web = webFor pkgs;
        in
        {
          default = rust.binaries;
          inherit (rust) binaries;
          web-dist = web.dist;
          controlroom-web = rust.controlroomWeb;
          controlroom-accounts = rust.controlroomAccounts;
          controlroom-agentd = rust.controlroomAgentd;
          controlroom-egress = rust.controlroomEgress;
          controlroom-vmbridge = rust.controlroomVmbridge;
          controlroom-vmnotify = rust.controlroomVmnotify;
          # pi pinned for controlroom: launcher, @controlroom/pi, OAuth and models helpers.
          controlroom-pi = (piFor pkgs).bundle;
          # The Playwright runner of the VM test and the VM test run ($out has its logs).
          vm-e2e-runner = web.e2eVm;
        }
        // pkgs.lib.optionalAttrs (pkgs.stdenv.hostPlatform.system == "x86_64-linux") {
          vm-e2e-run = (e2eFor pkgs).run;
          vm-e2e-driver = (e2eFor pkgs).test.driver;
        }
      );

      checks = forAllSystems (
        pkgs:
        let
          rust = rustFor pkgs;
          web = webFor pkgs;
        in
        {
          inherit (rust)
            binaries
            clippy
            fmt
            test
            ;
          controlroom-web = rust.controlroomWeb;
          protocol-ts-drift = rust.protocolTsDrift;
          protocol-doc = rust.protocolDoc;
          web-check = web.check;
          # @controlroom/pi's unit tests.
          extension-pi = (extensionFor pkgs).check;
          # pi takes the code path of each stand-in models.configure gives it.
          agentd-pi-subscription-token = rust.piSubscriptionToken (piFor pkgs).bundle;
          # No trace of removed concepts or use-case terms (nix/concept-ban.toml).
          concept-ban = import ./nix/concept-ban.nix {
            inherit pkgs;
            src = self;
          };
          # services.controlroom's assertions and generated settings, and the deployment guide's
          # example (nix/examples, shown verbatim in docs/deployment.md).
          module-eval = import ./nix/tests/module-eval.nix {
            inherit pkgs nixpkgs;
            module = ./nix/module.nix;
            microvmHost = microvm.nixosModules.host;
            controlroom = self;
            examples = ./nix/examples;
            deployment = ./docs/deployment.md;
          };
        }
        // (piFor pkgs).checks
        # The NixOS VM tests (need KVM; the microVM ones nested KVM): x86_64 only.
        // pkgs.lib.optionalAttrs (pkgs.stdenv.hostPlatform.system == "x86_64-linux") {
          # The browser end-to-end test: web, controller, accounts, two agent microVMs, each with
          # its egress and agent daemon, the mock model and a mock push service.
          vm-e2e = (e2eFor pkgs).check;
          # The agents' isolation: one agent microVM with its egress, mock upstreams and a
          # stand-in credentials socket (links, routes, rules, CONNECT policy, separation).
          microvm-test = import ./nix/tests/microvm.nix (
            microvmFor pkgs
            // {
              inherit pkgs;
              agentsModule = ./nix/microvm/agents.nix;
              rust = rustFor pkgs;
            }
          );
          # services.controlroom in a VM: secrets, OIDC rendering, systemd hardening, exposure.
          vm-module = import ./nix/tests/module.nix {
            inherit pkgs;
            module = ./nix/module.nix;
            microvmHost = microvm.nixosModules.host;
            package = rust.controlroomWeb;
            accounts = accountsFor pkgs;
          };
        }
      );

      devShells = forAllSystems (
        pkgs:
        let
          rust = rustFor pkgs;
          web = webFor pkgs;
        in
        {
          default = rust.craneLib.devShell {
            checks = self.checks.${pkgs.stdenv.hostPlatform.system};
            packages = [
              pkgs.cargo-nextest
              pkgs.nixfmt
              web.nodejs
              web.pnpm
            ];
          };
        }
      );

      formatter = forAllSystems (pkgs: pkgs.nixfmt-tree);
    };
}
