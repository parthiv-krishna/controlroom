# The browser end-to-end test (spec §14) in a NixOS VM: `server` runs everything of controlroom
# through the NixOS module (../module.nix): controlroom-web (dev-token mode on loopback) and
# controlroom-agentd (services.controlroom.agent) with the controlroom-pi bundle, so every pi runs
# here with its builtin tools, against the fixture tool's mock model. **Temporary:** pi runs
# unconfined as the agent user until agents run in VMs, and the mock model takes the sessions'
# stand-in keys until the credential proxy injects real ones. A mock push service stands in for
# Web Push. Headless Chromium drives the UI (web/e2e-vm).
#
# The test script (./e2e.py) runs one Playwright spec per scenario and does what a user or an
# operator would do in between: restart the agent daemon, release a waiting command.
#
# `run` always succeeds: its $out holds `status`, `seconds` (how long it took) and, on failure,
# the Playwright traces and the server, agent daemon and mock-model logs. `check` fails unless
# the run passed, pointing at them. A failed run is cached like any build: delete it to run it
# again (`--rebuild` runs it but keeps the first output, since logs differ).
#
#   nix build .#checks.x86_64-linux.vm-e2e     # the gate
#   nix store delete $(nix path-info .#vm-e2e-run) && nix build -L .#vm-e2e-run   # run again
#   nix build .#vm-e2e-run -o result           # result/ holds the logs
#   nix build .#vm-e2e-driver -o driver && mkdir out \
#     && TMPDIR=$(mktemp -d) driver/bin/nixos-test-driver -o out   # outside the sandbox
#     (faster to iterate; `--test-script` runs an edited copy of the script on the same VM)
{
  pkgs,
  module,
  rust,
  web,
  # services.controlroom.agent's packages: {package, piBundle}.
  agent,
}:
let
  # The server's throwaway secrets.
  secrets = "/var/lib/controlroom-e2e";

  # The mock model, on the server's loopback (where pi runs).
  mockPort = 4000;
  mockOrigin = "http://127.0.0.1:${toString mockPort}";

  # The agent command: controlroom-pi, offline.
  piOffline = pkgs.writeShellScriptBin "pi-offline" ''
    export PI_OFFLINE=1 PI_SKIP_VERSION_CHECK=1 PI_TELEMETRY=0
    exec controlroom-pi -- "$@"
  '';

  pushAddress = "11.0.0.1";
  pushTls = pkgs.runCommand "push-mock-tls" { nativeBuildInputs = [ pkgs.openssl ]; } ''
    mkdir $out
    openssl req -x509 -newkey ec -pkeyopt ec_paramgen_curve:P-256 -nodes -days 3650 \
      -subj /CN=push.example.com -addext subjectAltName=DNS:push.example.com \
      -keyout $out/key.pem -out $out/cert.pem
  '';
  # Logs the server name of each TLS handshake and how it ended (the server, not trusting the
  # certificate, gives up).
  pushMock = pkgs.writers.writePython3 "push-mock" { flakeIgnore = [ "E501" ]; } ''
    import socket
    import ssl

    context = ssl.SSLContext(ssl.PROTOCOL_TLS_SERVER)
    context.load_cert_chain("${pushTls}/cert.pem", "${pushTls}/key.pem")
    context.num_tickets = 0
    server_name = None


    def remember(_socket, name, _context):
        global server_name
        server_name = name


    context.sni_callback = remember
    listener = socket.create_server(("${pushAddress}", 443))
    while True:
        connection, _ = listener.accept()
        server_name = None
        try:
            with context.wrap_socket(connection, server_side=True) as tls:
                tls.recv(1)
                outcome = "closed"
        except (ssl.SSLError, OSError) as e:
            outcome = str(e)
        print(f"TLS handshake for {server_name}: {outcome}", flush=True)
  '';

  secretsUnit = [ "controlroom-e2e-secrets.service" ];

  test = pkgs.testers.runNixOSTest {
    name = "controlroom-e2e";

    nodes.server = {
      imports = [ module ];
      virtualisation = {
        memorySize = 4096;
        cores = 4;
      };
      environment.systemPackages = [
        web.e2eVm
        pkgs.curl
        pkgs.jq
      ];
      services.controlroom = {
        enable = true;
        package = rust.controlroomWeb;
        auth.mode = "dev-token";
        push = {
          vapidPrivateKeyFile = "${secrets}/vapid-key";
          subject = "mailto:alice@example.com";
        };

        agent = {
          inherit (agent) package piBundle;
          extraPackages = [ piOffline ];
          agents.agents.pi.command = "pi-offline";
          pi = {
            models.providers.mock = {
              baseUrl = "${mockOrigin}/v1";
              api = "openai-completions";
              # Resolved by `controlroom-agentd credential`; a session's agent dir holds a
              # stand-in. Until the VM lane, pi runs unconfined as the agent daemon's user and
              # can read its credentials.
              apiKey = "!cat $CREDENTIALS_DIRECTORY/mock";
              models = [
                {
                  id = "mock-model";
                  name = "Mock";
                  input = [ "text" ];
                  contextWindow = 128000;
                  maxTokens = 4096;
                  cost = {
                    input = 0;
                    output = 0;
                    cacheRead = 0;
                    cacheWrite = 0;
                  };
                }
              ];
            };
            settings = {
              defaultProvider = "mock";
              defaultModel = "mock-model";
              quietStartup = true;
            };
          };
          credentials.mock = "${secrets}/model-key";
        };
      };
      systemd.services.controlroom = {
        requires = secretsUnit;
        after = secretsUnit;
        environment.RUST_LOG = "info,controlroom_controller=debug";
      };
      systemd.services.controlroom-agent = {
        requires = secretsUnit;
        after = secretsUnit;
        environment.CONTROLROOM_AGENTD_LOG = "info,controlroom_runtime=debug";
      };
      # Root-only secrets, made once per VM as a deployer would.
      systemd.services.controlroom-e2e-secrets = {
        path = [ pkgs.openssl ];
        serviceConfig = {
          Type = "oneshot";
          RemainAfterExit = true;
        };
        script = ''
          umask 077
          mkdir -p ${secrets}
          [ -s ${secrets}/vapid-key ] \
            || openssl genpkey -algorithm EC -pkeyopt ec_paramgen_curve:P-256 > ${secrets}/vapid-key
          [ -s ${secrets}/model-key ] || echo "sk-e2e-$(openssl rand -hex 16)" > ${secrets}/model-key
        '';
      };

      # The mock model; it takes any key (see above).
      systemd.services.mock-model = {
        wantedBy = [ "multi-user.target" ];
        serviceConfig = {
          ExecStart = "${rust.binaries}/bin/controlroom-fixture-tool mock-model --listen 127.0.0.1:${toString mockPort}";
          DynamicUser = true;
        };
      };

      # The mock push service: push.example.com resolves to an address the server's SSRF guard
      # counts as public, which exists only on this VM's loopback. Its certificate isn't
      # trusted (the server only trusts the public web PKI), so a push ends after the TLS
      # handshake; the mock logs the name each handshake asked for.
      networking.hosts.${pushAddress} = [ "push.example.com" ];
      systemd.services.push-mock = {
        wantedBy = [ "multi-user.target" ];
        path = [ pkgs.iproute2 ];
        preStart = "ip address replace ${pushAddress}/32 dev lo";
        serviceConfig.ExecStart = pushMock;
      };
    };

    testScript = ''
      RUNNER = "${web.e2eVm}/bin/controlroom-e2e-vm"
    ''
    + builtins.readFile ./e2e.py;
  };

  run = test.overrideTestDerivation (_: {
    buildCommand = ''
      mkdir -p $out
      export LOGFILE=/dev/null
      start=$(date +%s)
      if ${test.driver}/bin/nixos-test-driver -o $out; then
        echo passed > $out/status
      else
        echo failed > $out/status
      fi
      echo $(( $(date +%s) - start )) > $out/seconds
    '';
  });
in
{
  inherit test run;

  check = pkgs.runCommand "controlroom-vm-e2e" { } ''
    if [ "$(cat ${run}/status)" != passed ]; then
      echo "The VM end-to-end test failed. Traces and logs: ${run}" >&2
      exit 1
    fi
    touch $out
  '';
}
