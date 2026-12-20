# The browser end-to-end test (spec §14) in a NixOS VM with nested KVM: `server` is a
# controlroom host through the NixOS module (../module.nix): controlroom-web with the controller
# behind a TLS front (nginx, at https://controlroom.example.com), signing in through a mock OIDC
# provider (./mock-idp.py: alice, a user, and bob, an admin), the accounts service, and two agents,
# `agent-alpha` (shared with the group `users`: alice and bob) and `agent-beta` (bob's only), each a microVM with its egress proxy and the agent daemon inside, running pi (the
# controlroom-pi bundle) with its builtin tools as `agent`. Both declare the account `mock` (a
# gateway the models scenario adds to the fixture tool's mock model, which requires its key);
# agent-alpha also `openai-codex` (an expired sign-in the credential scenario adds). agent-alpha
# starts with the host; agent-beta doesn't (`autostart` off) and sleeps until the agents
# scenario's first call to it wakes it. The
# specialisation `beta-changed` declares another configuration of agent-beta, which the agents
# scenario switches to; `beta-idle` (the idle scenario's) the same one, stopped after a minute
# without work. A mock push service stands in for Web Push. Headless Chromium drives the
# UI (web/e2e-vm).
#
# The test script (./e2e.py) runs one Playwright spec per scenario and does what a user or an
# operator would do in between: restart the agent daemon (in the VM) and the controller, release a
# waiting command, put a sign-in into the accounts service, switch the host's configuration. It
# reads the guests through a test-only command channel on vsock (./microvm-exec.py), not part of
# the product.
#
# `run` always succeeds: its $out holds `status`, `seconds` (how long it took) and, on failure,
# the Playwright traces and the host's, accounts', egress's and agent daemon's logs. `check` fails
# unless the run passed, pointing at them. A failed run is cached like any build: delete it to
# run it again (`--rebuild` runs it but keeps the first output, since logs differ).
#
#   nix build .#checks.x86_64-linux.vm-e2e     # the gate
#   nix store delete $(nix path-info .#vm-e2e-run) && nix build -L .#vm-e2e-run   # run again
#   nix build .#vm-e2e-run -o result           # result/ holds the logs
#   nix build .#vm-e2e-driver -o driver && mkdir out \
#     && TMPDIR=$(mktemp -d) driver/bin/nixos-test-driver -o out   # outside the sandbox
{
  pkgs,
  module,
  rust,
  web,
  # services.controlroom.accounts's packages: {package, piBundle}.
  accounts,
  # services.controlroom.agentHost's packages.
  agentHost,
  # microvm.nix's host module.
  microvmHost,
}:
let
  # The host's throwaway secrets.
  secrets = "/var/lib/controlroom-e2e";

  # The mock model, on the host's loopback (where the agent's egress reaches it).
  mockPort = 4000;

  # The mock OIDC provider, on the host's loopback.
  idpIssuer = "http://127.0.0.1:4100";
  mockIdp = pkgs.writers.writePython3 "mock-idp" {
    libraries = [ pkgs.python3Packages.cryptography ];
    flakeIgnore = [ "E501" ];
  } (builtins.readFile ./mock-idp.py);

  # The TLS front's throwaway certificate (the browser ignores certificate errors).
  publicName = "controlroom.example.com";
  frontTls = pkgs.runCommand "controlroom-front-tls" { nativeBuildInputs = [ pkgs.openssl ]; } ''
    mkdir $out
    openssl req -x509 -newkey ec -pkeyopt ec_paramgen_curve:P-256 -nodes -days 3650 \
      -subj /CN=${publicName} -addext subjectAltName=DNS:${publicName} \
      -keyout $out/key.pem -out $out/cert.pem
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

  exec = pkgs.writers.writePython3Bin "microvm-exec" { flakeIgnore = [ "E501" ]; } (
    builtins.readFile ./microvm-exec.py
  );

  # Test-only, in the agent's VM: the command channel (as `agent`, who has sudo) and the agent
  # daemon's debug log.
  guestModule = {
    systemd.services.microvm-test-exec = {
      description = "test-only command channel (vsock port 1025)";
      wantedBy = [ "multi-user.target" ];
      path = [ pkgs.bash ];
      environment.HOME = "/home/agent";
      serviceConfig = {
        User = "agent";
        Group = "users";
        WorkingDirectory = "/home/agent";
        ExecStart = "${exec}/bin/microvm-exec serve 1025";
        Restart = "always";
      };
    };
    systemd.services.controlroom-agentd.environment.CONTROLROOM_AGENTD_LOG = "info,controlroom_runtime=debug,controlroom_agentd=debug";
  };

  secretsUnit = [ "controlroom-e2e-secrets.service" ];

  # agent-beta's AGENTS.md after the agents scenario's host switch.
  betaChangedMd = "Work in your session's directory. Keep it tidy.";

  test = pkgs.testers.runNixOSTest {
    name = "controlroom-e2e";

    nodes.server = {
      imports = [
        microvmHost
        module
      ];
      virtualisation = {
        memorySize = 12288;
        cores = 6;
        diskSize = 8192;
        # Nested KVM for the agent's cloud-hypervisor.
        qemu.options = [ "-cpu max" ];
      };
      # The guest's PTP clock (ptp_kvm) needs a TSC clocksource on its KVM host.
      boot.kernelParams = [
        "clocksource=tsc"
        "tsc=reliable"
      ];
      environment.systemPackages = [
        web.e2eVm
        exec
        pkgs.curl
        pkgs.jq
      ];
      services.controlroom = {
        enable = true;
        package = rust.controlroomWeb;
        publicUrl = "https://${publicName}";
        auth.oidc = {
          issuer = idpIssuer;
          clientId = "controlroom";
          clientSecretFile = "${secrets}/oidc-client-secret";
          allowedGroups = [ "users" ];
          adminGroups = [ "admins" ];
        };
        push = {
          vapidPrivateKeyFile = "${secrets}/vapid-key";
          subject = "mailto:alice@example.com";
        };
        accounts = {
          inherit (accounts) package piBundle;
        };
        agentHost = agentHost;
        agents.agent-beta = {
          autostart = false;
          access.users = [ "bob" ];
          memory = 2048;
          vcpus = 2;
          homeSize = 1024;
          stateSize = 256;
          storeOverlaySize = 512;
          models.accounts = [ "mock" ];
          modules = [ guestModule ];
          pi = {
            settings.quietStartup = true;
            agentsMd = "Work in your session's directory.";
          };
        };
        agents.agent-alpha = {
          autostart = true;
          access.groups = [ "users" ];
          memory = 3072;
          vcpus = 2;
          homeSize = 2048;
          stateSize = 512;
          storeOverlaySize = 1024;
          models.accounts = [
            "mock"
            "openai-codex"
          ];
          modules = [ guestModule ];
          pi = {
            settings.quietStartup = true;
            agentsMd = "Work in your session's directory.";
          };
        };
      };
      # Another configuration of agent-beta, as a host switch would declare it: the running VM
      # keeps the one it booted until the controller restarts it.
      specialisation.beta-changed.configuration.services.controlroom.agents.agent-beta.pi.agentsMd =
        pkgs.lib.mkForce betaChangedMd;
      # The same agent-beta, stopped after a minute without work: only the manifest changes (the
      # VM's configuration is beta-changed's), so the switch restarts nothing.
      specialisation.beta-idle.configuration.services.controlroom.agents.agent-beta = {
        pi.agentsMd = pkgs.lib.mkForce betaChangedMd;
        idleStop = 1;
      };
      systemd.services.controlroom = {
        requires = secretsUnit;
        after = secretsUnit;
        environment.RUST_LOG = "info,controlroom_controller=debug";
      };
      systemd.services.controlroom-accounts.environment.CONTROLROOM_ACCOUNTS_LOG = "info,controlroom_accounts=debug";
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
          [ -s ${secrets}/oidc-client-secret ] || openssl rand -hex 24 > ${secrets}/oidc-client-secret
        '';
      };

      # The mock model; only requests carrying its key get an answer (the agent's egress injects
      # it).
      systemd.services.mock-model = {
        wantedBy = [ "multi-user.target" ];
        requires = secretsUnit;
        after = secretsUnit;
        serviceConfig.ExecStart = "${rust.binaries}/bin/controlroom-fixture-tool mock-model --listen 127.0.0.1:${toString mockPort} --api-key-file ${secrets}/model-key";
      };

      # The mock OIDC provider (the controller's issuer), with the client secret the controller has.
      systemd.services.mock-idp = {
        wantedBy = [ "multi-user.target" ];
        requires = secretsUnit;
        after = secretsUnit;
        serviceConfig.ExecStart = "${mockIdp} ${idpIssuer} ${secrets}/oidc-client-secret";
      };

      # The TLS front, as a deployment's reverse proxy: https://controlroom.example.com (on this
      # VM's loopback) to the controller, WebSockets included.
      networking.hosts."127.0.0.1" = [ publicName ];
      services.nginx = {
        enable = true;
        virtualHosts.${publicName} = {
          onlySSL = true;
          listen = [
            {
              addr = "127.0.0.1";
              port = 443;
              ssl = true;
            }
          ];
          sslCertificate = "${frontTls}/cert.pem";
          sslCertificateKey = "${frontTls}/key.pem";
          locations."/" = {
            proxyPass = "http://127.0.0.1:8080";
            proxyWebsockets = true;
            recommendedProxySettings = true;
            extraConfig = "proxy_read_timeout 1h;";
          };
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
    meta.timeout = 3600;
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
