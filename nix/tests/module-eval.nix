# Evaluates `services.controlroom` (../module.nix) in a few configurations and compares its
# assertions and the generated settings and credentials with what is expected. Pure
# evaluation, no VM: the runtime side is ./module.nix.
#
# Also evaluates the deployment guide's example (../examples: the host's flake, its
# configuration and an agent's file) through this flake's `nixosModules.default`, checks the
# agent's manifest entry and guest, and that docs/deployment.md shows each example file
# verbatim (and no other Nix block), so the documented example can't rot.
#
#   nix build .#checks.x86_64-linux.module-eval
{
  pkgs,
  module,
  # microvm.nix's host module (services.controlroom declares agents on it).
  microvmHost,
  # This flake (the example's `controlroom` input) and its nixpkgs input.
  controlroom,
  nixpkgs,
  # ../examples and docs/deployment.md.
  examples,
  deployment,
}:
let
  inherit (pkgs) lib;

  nixos =
    services:
    import "${pkgs.path}/nixos/lib/eval-config.nix" {
      system = null;
      modules = [
        microvmHost
        module
        {
          nixpkgs.hostPlatform = pkgs.stdenv.hostPlatform.system;
          boot.isContainer = true;
          system.stateVersion = lib.trivial.release;
          services.controlroom = {
            enable = true;
            # Never built: only the module's own logic is evaluated.
            package = pkgs.emptyDirectory;
            accounts = {
              package = pkgs.emptyDirectory;
              piBundle = pkgs.emptyDirectory;
            };
          };
        }
        { inherit services; }
      ];
    };
  eval = services: (nixos services).config;
  evalOptions = services: (nixos services).options;

  # The failed assertions defined by the module and its agents module (other modules' aren't
  # evaluated: some of them need a complete system).
  failedAssertions =
    options:
    let
      definitions = options.assertions.definitionsWithLocations;
      ours = lib.concatMap (d: d.value) (
        lib.filter (d: lib.hasPrefix (dirOf (toString module)) d.file) definitions
      );
    in
    map (a: a.message) (lib.filter (a: !a.assertion) ours);
  failures = services: failedAssertions (evalOptions services);

  # The deployment guide's host, as its flake builds it (here for this platform).
  example =
    let
      flake = import "${examples}/flake.nix";
      outputs = flake.outputs {
        self = outputs;
        inherit nixpkgs controlroom;
      };
    in
    outputs.nixosConfigurations.devbox.extendModules {
      modules = [ { nixpkgs.hostPlatform = lib.mkForce pkgs.stdenv.hostPlatform.system; } ];
    };
  guest = example.config.microvm.vms.agent-alpha.config.config;
  exampleActual = {
    failures = failedAssertions example.options;
    settings = removeAttrs example.config.services.controlroom.settings [ "systemctl" ];
    egressCredentials =
      example.config.systemd.services.controlroom-egress-agent-alpha.serviceConfig.LoadCredential;
    guest = {
      inherit (guest.microvm) mem vcpu;
      routeHosts = guest.networking.hosts."127.0.0.1";
      inherit (guest.nix.settings) substituters trusted-public-keys;
      gitconfig = guest.environment.etc.gitconfig.text;
      agentsMd = guest.environment.etc."controlroom/pi/AGENTS.md".text;
    };
  };
  exampleExpected = {
    failures = [ ];
    settings = {
      listen = "127.0.0.1:8080";
      agents_manifest = "/etc/controlroom/agents.json";
      accounts_socket = "/run/controlroom-accounts/models.sock";
      public_url = "https://controlroom.example.com";
      auth = {
        mode = "oidc";
        oidc = {
          issuer = "https://id.example.com";
          client_id = "controlroom";
          client_secret_file = "oidc-client-secret";
          allowed_subjects = [ ];
          allowed_groups = [ "controlroom" ];
          admin_subjects = [ ];
          admin_groups = [ "controlroom-admins" ];
        };
      };
      push.vapid_key_file = "vapid-key";
    };
    egressCredentials = [
      "api:/run/secrets/agent-alpha/api-token"
      "forge:/run/secrets/agent-alpha/forge-token"
    ];
    guest = {
      mem = 4096;
      vcpu = 4;
      routeHosts = [
        "api.internal"
        "cache.internal"
        "forge.internal"
      ];
      substituters = [ "http://cache.internal" ];
      trusted-public-keys = [ "cache.example.com-1:zg/x8JGMgkdbbhKPIdqQqCkcosGx3IQQiHpKEgjn+Oc=" ];
      gitconfig = ''
        [user]
          name = agent-alpha
          email = agent-alpha@example.com
      '';
      agentsMd = ''
        Work in the session's directory and commit as you go.
        Clone repositories from http://forge.internal; open pull requests there.
      '';
    };
  };
  # The example's manifest (a generated file).
  exampleManifest = example.config.services.controlroom.agentHost.manifest;
  manifestExpected = {
    version = 1;
    agents = [
      {
        name = "agent-alpha";
        memory = 4096;
        vcpus = 4;
        vm_unit = "microvm@agent-alpha.service";
        vm_state_dir = "/var/lib/microvms/agent-alpha";
        egress_unit = "controlroom-egress-agent-alpha.service";
        egress_user = "cr-egress-agent-alpha";
        vsock_socket = "/run/controlroom-agents/agent-alpha/vsock.sock";
        egress_log = "/var/log/controlroom-egress/agent-alpha/egress.jsonl";
        routes = [
          {
            name = "api";
            host = "api.internal";
          }
          {
            name = "cache";
            host = "cache.internal";
          }
          {
            name = "forge";
            host = "forge.internal";
          }
        ];
        accounts = [
          "anthropic"
          "openai-codex"
        ];
        egress_allow = [
          "packages.example.org"
          "*.example.net"
        ];
        idle_stop_s = 3600;
        access = {
          users = [ "alice" ];
          groups = [ "controlroom" ];
        };
      }
    ];
  };

  rendered =
    services:
    let
      config = eval services;
    in
    {
      inherit (config.services.controlroom) settings;
      inherit (config.systemd.services.controlroom.serviceConfig) LoadCredential;
    };

  oidc = {
    controlroom = {
      publicUrl = "https://controlroom.example.com";
      auth.oidc = {
        issuer = "https://id.example.com";
        clientIdFile = "/run/secrets/client-id";
        clientSecretFile = "/run/secrets/client-secret";
        allowedGroups = [ "controlroom" ];
        adminSubjects = [ "root" ];
      };
      push.vapidPrivateKeyFile = "/run/secrets/vapid";
    };
  };

  actual = {
    nothingConfigured = failures { };
    oidc = failures oidc;
    oidcRendered = rendered oidc;
    bothClientIds = failures (
      lib.recursiveUpdate oidc { controlroom.auth.oidc.clientId = "controlroom"; }
    );
    devTokenOnLoopback = failures {
      controlroom = {
        auth.mode = "dev-token";
      };
    };
    devTokenRendered = rendered {
      controlroom = {
        auth.mode = "dev-token";
        port = 9000;
        settings.session_ttl_days = 7;
      };
    };
    devTokenEverywhere = failures {
      controlroom = {
        auth.mode = "dev-token";
        listenAddress = "0.0.0.0";
      };
    };
    # An agent's access names real subjects and groups: an empty one is refused.
    emptyAccessRefused =
      !(builtins.tryEval (
        builtins.deepSeq
          (eval { controlroom.agents.agent-beta.access.groups = [ " " ]; })
          .services.controlroom.agents.agent-beta.access
          true
      )).success;
  };

  expected = {
    nothingConfigured = [
      "services.controlroom.publicUrl must be set to an https origin with OIDC (it defines the redirect URI and the allowed Host and Origin)."
      "services.controlroom.auth.oidc needs issuer and clientSecretFile."
      "services.controlroom.auth.oidc needs exactly one of clientId and clientIdFile."
      "services.controlroom.auth.oidc needs allowedSubjects, allowedGroups, adminSubjects or adminGroups; nobody could sign in."
    ];
    oidc = [ ];
    oidcRendered = {
      settings = {
        listen = "127.0.0.1:8080";
        agents_manifest = "/etc/controlroom/agents.json";
        accounts_socket = "/run/controlroom-accounts/models.sock";
        systemctl = "${pkgs.systemd}/bin/systemctl";
        public_url = "https://controlroom.example.com";
        auth = {
          mode = "oidc";
          oidc = {
            issuer = "https://id.example.com";
            client_id_file = "oidc-client-id";
            client_secret_file = "oidc-client-secret";
            allowed_subjects = [ ];
            allowed_groups = [ "controlroom" ];
            admin_subjects = [ "root" ];
            admin_groups = [ ];
          };
        };
        push.vapid_key_file = "vapid-key";
      };
      LoadCredential = [
        "oidc-client-id:/run/secrets/client-id"
        "oidc-client-secret:/run/secrets/client-secret"
        "vapid-key:/run/secrets/vapid"
      ];
    };
    bothClientIds = [
      "services.controlroom.auth.oidc needs exactly one of clientId and clientIdFile."
    ];
    devTokenOnLoopback = [ ];
    devTokenRendered = {
      settings = {
        listen = "127.0.0.1:9000";
        agents_manifest = "/etc/controlroom/agents.json";
        accounts_socket = "/run/controlroom-accounts/models.sock";
        systemctl = "${pkgs.systemd}/bin/systemctl";
        auth.mode = "dev-token";
        session_ttl_days = 7;
      };
      LoadCredential = [ ];
    };
    devTokenEverywhere = [
      "services.controlroom.auth.mode = \"dev-token\" is only allowed on a loopback listenAddress."
    ];
    emptyAccessRefused = true;
  };

  json = name: value: pkgs.writeText name (builtins.toJSON value);
  compare = what: expected: actual: ''
    if ! diff -u <(jq -S . ${expected}) <(jq -S . ${actual}); then
      echo "${what} differently than expected (- expected, + actual)" >&2
      exit 1
    fi
  '';
in
pkgs.runCommand "controlroom-module-eval"
  {
    nativeBuildInputs = [
      pkgs.jq
      pkgs.python3
    ];
  }
  ''
    ${compare "services.controlroom evaluates" (json "expected.json" expected) (
      json "actual.json" actual
    )}
    ${compare "the deployment guide's example evaluates" (json "example-expected.json" exampleExpected) (
      json "example-actual.json" exampleActual
    )}
    ${compare "the deployment guide's example declares its agent" (json "manifest-expected.json" manifestExpected) exampleManifest}
    python3 ${./docs-examples.py} ${deployment} ${examples}
    touch $out
  ''
