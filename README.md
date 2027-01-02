# Oxibooru

Oxibooru is an image board engine based on [Szurubooru](https://github.com/rr-/szurubooru). The backend has been entirely rewritten in Rust with a focus on performance 🚀.

If you're interested in migrating a Szurubooru instance to an Oxibooru one, see the [conversion guide](docs/CONVERSION.md).

If you're interested in contributing, see the [development guide](docs/DEV.md).

## Features

- Post content: images (JPG, PNG, BMP, GIF, WEBP, JPEGXL), videos (MP4, MOV, WEBM), Flash animations, and documents (PDF)
- Post comments
- Post descriptions
- Post notes / annotations, including arbitrary polygons
- Rich JSON REST API ([see documentation](docs/API.md))
- Token based authentication for clients
- Rich search system
- Rich privilege system
- Autocomplete in search and while editing tags
- Tag categories
- Tag suggestions
- Tag implications (adding a tag automatically adds another)
- Tag aliases
- Pools and pool categories
- Duplicate and similarity detection
- Post rating and favoriting; comment rating
- Polished UI
- Browser configurable endless paging
- Browser configurable backdrop grid for transparent images

## Installation

### Docker

It is recommended that you use Docker for deployment. See [installation instructions.](docs/INSTALL.md)

### NixOS

You can install oxibooru by adding it as a flake, and import the `oxibooru` module

```nix
# flake.nix
{
  inputs.oxibooru.url = "github:liamw1/oxibooru";

  outputs = { nixpkgs, oxibooru, ... }: {
    nixosConfiguration.your_machine = nixpkgs.lib.nixosSystem {
      # specialArgs = { ... };
      modules = [
        oxibooru.nixosModules.default
        # ...
      ];
    };
  };
}
```

Then you can configure your oxibooru instance like so
```nix
{config, pkgs, lib, ...}: {
  services.postgresql.enable = true;

  services.oxibooru = {
    enable = true;
    secretsFile = "/path/to/secret_file";
    settings.domain = "https://booru.example.com";
    nginx = {
      enable = true;
      virtualHost = "booru.example.com";
    };
    # see nix/oxibooru.nix for complete list
  };
}
```

## License

[GPLv3](LICENSE.md).
