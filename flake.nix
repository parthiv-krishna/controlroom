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
      # services.controlroom.agent's packages.
      agentFor = pkgs: {
        package = (rustFor pkgs).controlroomAgentd;
        piBundle = (piFor pkgs).bundle;
      };
      # services.controlroom.agentHost's packages.
      agentHostFor = pkgs: {
        egress = (rustFor pkgs).controlroomEgress;
        vmbridge = (rustFor pkgs).controlroomVmbridge;
        vmnotify = (rustFor pkgs).controlroomVmnotify;
      };
      e2eFor =
        pkgs:
        import ./nix/tests/e2e.nix {
          inherit pkgs;
          module = ./nix/module.nix;
          rust = rustFor pkgs;
          web = webFor pkgs;
          agent = agentFor pkgs;
        };
      rustFor =
        pkgs:
        import ./nix/rust.nix {
          inherit pkgs crane;
          webDist = (webFor pkgs).dist;
        };
    in
    {
      # services.controlroom (with services.controlroom.agent), the packages defaulting to this
      # flake's own.
      nixosModules.default =
        { lib, pkgs, ... }:
        let
          packages = self.packages.${pkgs.stdenv.hostPlatform.system};
        in
        {
          imports = [ ./nix/module.nix ];
          services.controlroom = {
            package = lib.mkDefault packages.controlroom-web;
            agent = {
              package = lib.mkDefault packages.controlroom-agentd;
              piBundle = lib.mkDefault packages.controlroom-pi;
            };
          };
        };

      # services.controlroom.agents and services.controlroom.agentHost (agents as microVMs,
      # nix/microvm/agents.nix), with microvm.nix's host module and this flake's packages.
      nixosModules.agents =
        { lib, pkgs, ... }:
        let
          packages = self.packages.${pkgs.stdenv.hostPlatform.system};
        in
        {
          imports = [
            microvm.nixosModules.host
            ./nix/microvm/agents.nix
          ];
          services.controlroom.agentHost = {
            egress = lib.mkDefault packages.controlroom-egress;
            vmbridge = lib.mkDefault packages.controlroom-vmbridge;
            vmnotify = lib.mkDefault packages.controlroom-vmnotify;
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
          controlroom-agentd = rust.controlroomAgentd;
          controlroom-egress = rust.controlroomEgress;
          controlroom-vmbridge = rust.controlroomVmbridge;
          controlroom-vmnotify = rust.controlroomVmnotify;
          # pi pinned for controlroom: launcher, @controlroom/pi, OAuth helper.
          controlroom-pi = (piFor pkgs).bundle;
          # The Playwright runner of the VM test and the VM test run ($out has its logs).
          vm-e2e-runner = web.e2eVm;
        }
        // pkgs.lib.optionalAttrs (pkgs.stdenv.hostPlatform.system == "x86_64-linux") {
          vm-e2e-run = (e2eFor pkgs).run;
          vm-e2e-driver = (e2eFor pkgs).test.driver;
          # One agent microVM with its egress, mock upstreams and a stand-in credentials socket
          # (nested KVM; minutes). Not a check: `nix build -L .#microvm-test`.
          microvm-test = import ./nix/tests/microvm.nix {
            inherit pkgs nixpkgs;
            agentsModule = ./nix/microvm/agents.nix;
            microvmHost = microvm.nixosModules.host;
            agentHost = agentHostFor pkgs;
            rust = rustFor pkgs;
          };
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
          web-check = web.check;
          # @controlroom/pi's unit tests.
          extension-pi = (extensionFor pkgs).check;
          # pi sends a pasted Anthropic subscription token's stand-in as a subscription's.
          agentd-pi-subscription-token = rust.piSubscriptionToken (piFor pkgs).bundle;
          # No trace of removed concepts or use-case terms (nix/concept-ban.toml).
          concept-ban = import ./nix/concept-ban.nix {
            inherit pkgs;
            src = self;
          };
          # services.controlroom's assertions and generated settings.
          module-eval = import ./nix/tests/module-eval.nix {
            inherit pkgs;
            module = ./nix/module.nix;
          };
        }
        // (piFor pkgs).checks
        # The browser end-to-end test in NixOS VMs (needs KVM): x86_64 only.
        // pkgs.lib.optionalAttrs (pkgs.stdenv.hostPlatform.system == "x86_64-linux") {
          # The browser end-to-end test: web server, agent daemon and the mock model on one VM.
          vm-e2e = (e2eFor pkgs).check;
          # services.controlroom in a VM: secrets, OIDC rendering, systemd hardening, exposure.
          vm-module = import ./nix/tests/module.nix {
            inherit pkgs;
            module = ./nix/module.nix;
            package = rust.controlroomWeb;
            agent = agentFor pkgs;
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
