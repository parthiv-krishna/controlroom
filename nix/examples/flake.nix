# flake.nix: the host's flake.
{
  inputs = {
    nixpkgs.url = "github:NixOS/nixpkgs/nixos-unstable";
    # No `inputs.nixpkgs.follows`: controlroom pins the pi it is validated against.
    controlroom.url = "git+https://git.example.com/alice/controlroom?ref=main";
  };

  outputs =
    { nixpkgs, controlroom, ... }@inputs:
    {
      nixosConfigurations.devbox = nixpkgs.lib.nixosSystem {
        system = "x86_64-linux";
        # The agents' files use `inputs.nixpkgs` (their `nix` command's `nixpkgs`).
        specialArgs = { inherit inputs; };
        modules = [
          # services.controlroom, with microvm.nix's host module and controlroom's packages.
          controlroom.nixosModules.default
          ./configuration.nix
        ];
      };
    };
}
