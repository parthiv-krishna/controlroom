# agents/agent-alpha.nix: one agent, a microVM with its own disks, accounts and egress.
{ inputs, pkgs, ... }:
{
  services.controlroom.agents.agent-alpha = {
    # Resources: RAM in MiB (about 280 per concurrent pi session, plus the guest's base),
    # virtual CPUs, and the /home volume in MiB.
    memory = 4096;
    vcpus = 4;
    homeSize = 32768;
    # Minutes without work before controlroom stops the VM (it sleeps; anything addressed to
    # it starts it again); null: never.
    idleStop = 60;

    # Who may use it (its sessions, terminals and egress log, and so its accounts and routes):
    # OIDC subjects and groups. Without `access`, only admins may.
    access = {
      users = [ "alice" ];
      groups = [ "controlroom" ];
    };

    # The model accounts it may use, by name, as set up in Settings › Models.
    models.accounts = [
      "anthropic"
      "openai-codex"
    ];

    # The forge, through its service account: clone, push branches, open pull requests.
    forge = {
      upstream = "https://forge.example.com";
      secretFile = "/run/secrets/agent-alpha/forge-token";
      allow = [
        "GET /*/*.git/info/refs"
        "POST /*/*.git/git-upload-pack"
        "POST /*/*.git/git-receive-pack"
        "GET /api/v1/**"
        "POST /api/v1/repos/*/*/pulls"
      ];
      gitName = "agent-alpha";
      gitEmail = "agent-alpha@example.com";
    };

    routes = {
      # A read-only HTTP API, at http://api.internal in the VM.
      api = {
        upstream = "https://api.example.com";
        methods = [ "GET" ];
        allow = [ "GET /api/v1/**" ];
        secretFile = "/run/secrets/agent-alpha/api-token";
      };
      # A binary cache, at http://cache.internal in the VM.
      cache = {
        upstream = "https://cache.example.com";
        methods = [
          "GET"
          "HEAD"
        ];
      };
    };
    substituters = [ "http://cache.internal" ];
    trustedPublicKeys = [ "cache.example.com-1:zg/x8JGMgkdbbhKPIdqQqCkcosGx3IQQiHpKEgjn+Oc=" ];
    nixpkgs = inputs.nixpkgs;

    # HTTPS hosts it may reach directly (CONNECT, port 443 unless given).
    egress.allow = [
      "packages.example.org"
      "*.example.net"
    ];

    packages = [
      pkgs.ripgrep
      pkgs.nodejs
    ];
    pi = {
      settings.defaultThinkingLevel = "medium";
      agentsMd = ''
        Work in the session's directory and commit as you go.
        Clone repositories from http://forge.internal; open pull requests there.
      '';
    };
  };
}
