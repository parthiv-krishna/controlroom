# configuration.nix: the host's NixOS configuration (next to its hardware and other services).
{
  # Each agent in its own file.
  imports = [ ./agents/agent-alpha.nix ];

  services.controlroom = {
    enable = true;
    # The default listener: loopback, behind the reverse proxy below.
    listenAddress = "127.0.0.1";
    port = 8080;
    publicUrl = "https://controlroom.example.com";
    auth.oidc = {
      issuer = "https://id.example.com";
      clientId = "controlroom";
      # Secrets are root-only files outside the Nix store (sops-nix, agenix or any other tool).
      clientSecretFile = "/run/secrets/controlroom/oidc-client-secret";
      # Members of `controlroom` sign in; those of `controlroom-admins` too, and they manage the
      # model accounts (Settings › Models) and the agents without an access list.
      allowedGroups = [ "controlroom" ];
      adminGroups = [ "controlroom-admins" ];
    };
    push.vapidPrivateKeyFile = "/run/secrets/controlroom/vapid-key";
  };

  # TLS and the public name: any reverse proxy to 127.0.0.1:8080 (WebSockets included).
  services.caddy = {
    enable = true;
    virtualHosts."controlroom.example.com".extraConfig = ''
      reverse_proxy 127.0.0.1:8080
    '';
  };
}
