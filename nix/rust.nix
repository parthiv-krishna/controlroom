# Rust builds via crane. Cargo is the source of truth; this wraps it for
# `nix build` / `nix flake check`. `webDist` is the built UI (nix/web.nix).
{
  pkgs,
  crane,
  webDist,
}:
let
  inherit (pkgs) lib;

  craneLib = (crane.mkLib pkgs).overrideToolchain (
    p: p.rust-bin.fromRustupToolchainFile ../rust-toolchain.toml
  );

  # Cargo sources plus test data that crates read at test time.
  # Workstreams add their data directories here (e.g. ../fixtures).
  testDataDirs = lib.filter builtins.pathExists [
    ../fixtures
    ../crates/agentd/tests/golden
    ../crates/drivers/tests/golden
  ];
  src = lib.fileset.toSource {
    root = ../.;
    fileset = lib.fileset.unions ([ (craneLib.fileset.commonCargoSources ../.) ] ++ testDataDirs);
  };

  commonArgs = {
    inherit src;
    pname = "controlroom";
    # Crates inherit the Cargo workspace version, which crane can't resolve.
    version = (lib.importTOML ../Cargo.toml).workspace.package.version;
    strictDeps = true;
  };

  # Dependencies only; cached separately from our own code.
  cargoArtifacts = craneLib.buildDepsOnly commonArgs;

  binaries = craneLib.buildPackage (
    commonArgs
    // {
      inherit cargoArtifacts;
      doCheck = false; # tests run in the `test` check
    }
  );

  # The TypeScript drift test, with the checked-in bindings (web UI and pi extension) in the
  # source so it compares instead of skipping (the plain `test` check doesn't see them).
  protocolTsDrift = craneLib.cargoTest (
    commonArgs
    // {
      pname = "controlroom-protocol-ts-drift";
      src = lib.fileset.toSource {
        root = ../.;
        fileset = lib.fileset.unions [
          (craneLib.fileset.commonCargoSources ../.)
          ../web/src/lib/protocol
          ../extensions/pi/src/protocol
        ];
      };
      inherit cargoArtifacts;
      cargoTestExtraArgs = "-p controlroom-protocol --test typescript";
      CONTROLROOM_TS_DRIFT_REQUIRED = "1";
    }
  );

  # docs/protocol.md names every method of each API (the plain `test` check doesn't see the doc).
  protocolDoc = craneLib.cargoTest (
    commonArgs
    // {
      pname = "controlroom-protocol-doc";
      src = lib.fileset.toSource {
        root = ../.;
        fileset = lib.fileset.unions [
          (craneLib.fileset.commonCargoSources ../.)
          ../docs/protocol.md
        ];
      };
      inherit cargoArtifacts;
      cargoTestExtraArgs = "-p controlroom-protocol --test docs";
      CONTROLROOM_PROTOCOL_DOC_REQUIRED = "1";
    }
  );

  # The agent daemon in every agent VM: runs the agent's pi sessions; its supervisors are
  # started from this binary's own path.
  controlroomAgentd = craneLib.buildPackage (
    commonArgs
    // {
      pname = "controlroom-agentd";
      inherit cargoArtifacts;
      cargoExtraArgs = "--locked -p controlroom-agentd";
      doCheck = false;
      doInstallCheck = true;
      installCheckPhase = ''
        [ "$($out/bin/controlroom-agentd --version)" = "controlroom-agentd ${commonArgs.version}" ]
      '';
      meta.mainProgram = "controlroom-agentd";
    }
  );

  # The accounts service on the host (spec §11.3): model accounts, sign-ins, credentials.
  controlroomAccounts = craneLib.buildPackage (
    commonArgs
    // {
      pname = "controlroom-accounts";
      inherit cargoArtifacts;
      cargoExtraArgs = "--locked -p controlroom-accounts";
      doCheck = false;
      doInstallCheck = true;
      installCheckPhase = ''
        [ "$($out/bin/controlroom-accounts --version)" = "controlroom-accounts ${commonArgs.version}" ]
      '';
      meta.mainProgram = "controlroom-accounts";
    }
  );

  # One agent's egress proxy (services.controlroom.agents, spec §11.2).
  controlroomEgress = craneLib.buildPackage (
    commonArgs
    // {
      pname = "controlroom-egress";
      inherit cargoArtifacts;
      cargoExtraArgs = "--locked -p controlroom-egress";
      doCheck = false;
      doInstallCheck = true;
      installCheckPhase = ''
        [ "$($out/bin/controlroom-egress --version)" = "controlroom-egress ${commonArgs.version}" ]
      '';
      meta.mainProgram = "controlroom-egress";
    }
  );

  # The guest's bridge to its egress proxy (in every agent VM).
  controlroomVmbridge = craneLib.buildPackage (
    commonArgs
    // {
      pname = "controlroom-vmbridge";
      inherit cargoArtifacts;
      cargoExtraArgs = "--locked -p controlroom-vsock --bin controlroom-vmbridge";
      doCheck = false;
      doInstallCheck = true;
      installCheckPhase = ''
        [ "$($out/bin/controlroom-vmbridge --version)" = "controlroom-vmbridge ${commonArgs.version}" ]
      '';
      meta.mainProgram = "controlroom-vmbridge";
    }
  );

  # The filter of an agent VM's service notifications (on the host, in its VM unit).
  controlroomVmnotify = craneLib.buildPackage (
    commonArgs
    // {
      pname = "controlroom-vmnotify";
      inherit cargoArtifacts;
      cargoExtraArgs = "--locked -p controlroom-vsock --bin controlroom-vmnotify";
      doCheck = false;
      doInstallCheck = true;
      installCheckPhase = ''
        [ "$($out/bin/controlroom-vmnotify --version)" = "controlroom-vmnotify ${commonArgs.version}" ]
      '';
      meta.mainProgram = "controlroom-vmnotify";
    }
  );

  # The web server with the UI embedded (copied to web/dist, where rust-embed reads it).
  controlroomWeb = craneLib.buildPackage (
    commonArgs
    // {
      pname = "controlroom-web";
      inherit cargoArtifacts;
      cargoExtraArgs = "--locked -p controlroom-web";
      doCheck = false;
      preBuild = ''
        mkdir -p web
        cp -r --no-preserve=mode ${webDist} web/dist
      '';
      doInstallCheck = true;
      installCheckPhase = ''
        runHook preInstallCheck
        [ "$($out/bin/controlroom-web --version)" = "controlroom-web ${commonArgs.version}" ]
        # The UI's hashed entry chunk is compiled in.
        grep -qF "$(basename ${webDist}/assets/index-*.js)" $out/bin/controlroom-web
        runHook postInstallCheck
      '';
    }
  );
in
{
  inherit
    craneLib
    binaries
    controlroomWeb
    controlroomAgentd
    controlroomAccounts
    controlroomEgress
    controlroomVmbridge
    controlroomVmnotify
    protocolTsDrift
    protocolDoc
    ;

  clippy = craneLib.cargoClippy (
    commonArgs
    // {
      inherit cargoArtifacts;
      cargoClippyExtraArgs = "--all-targets -- --deny warnings";
    }
  );

  fmt = craneLib.cargoFmt { src = craneLib.cleanCargoSource ../.; };

  test = craneLib.cargoTest (commonArgs // { inherit cargoArtifacts; });

  # The real pi request path of the stand-ins `models.configure` gives an agent's pi: the agent
  # daemon's ignored `pi_subscription_token` test, run against `piBundle` (controlroom-pi).
  piSubscriptionToken =
    piBundle:
    craneLib.cargoTest (
      commonArgs
      // {
        pname = "controlroom-pi-subscription-token";
        inherit cargoArtifacts;
        cargoTestExtraArgs = "-p controlroom-agentd --test pi_subscription_token -- --ignored";
        CR_TEST_PI_BUNDLE = piBundle;
      }
    );
}
