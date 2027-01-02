{
  description = "oxibooru image board";

  inputs = {
    nixpkgs.url = "github:NixOS/nixpkgs/nixpkgs-unstable";
    crane.url = "github:ipetkov/crane";
    flake-utils.url = "github:numtide/flake-utils";
    rust-overlay = {
      url = "github:oxalica/rust-overlay";
      inputs.nixpkgs.follows = "nixpkgs";
    };
  };

  outputs =
    {
      self,
      nixpkgs,
      crane,
      flake-utils,
      rust-overlay,
      ...
    }:
    flake-utils.lib.eachDefaultSystem (
      system:
      let
        pkgs = import nixpkgs {
          inherit system;
          overlays = [ (import rust-overlay) ];
        };
        inherit (pkgs) lib;

        # craneLib = crane.mkLib pkgs;
        # NOTE: can drop this when nixpkgs has 1.100.0
        craneLib = (crane.mkLib pkgs).overrideToolchain (p: p.rust-bin.stable."1.100.0".default);

        commonArgs = {
          src = craneLib.cleanCargoSource ./server;
          strictDeps = true;
          nativeBuildInputs = with pkgs; [
            pkg-config
            perl
          ];
          buildInputs = [ pkgs.openssl ];
          OPENSSL_NO_VENDOR = "1";
          cargoExtraArgs = "--locked --no-default-features";
          # NOTE: unpin when patch is merged
          outputHashes = {
            "git+https://github.com/liamw1/infer#a686611546156a1aec32a846023d39e863587ee2" =
              "sha256-VwTAH7kUjG1EKE/ICqMJWn3OWS2By9LOXac08wJjIvU=";
          };
        };

        serverSrc = lib.fileset.toSource {
          root = ./server;
          fileset = lib.fileset.unions [
            ./server/config.toml.dist
            ./server/migrations
            ./server/templates
            (craneLib.fileset.commonCargoSources ./server)
          ];
        };

        server = craneLib.buildPackage (
          commonArgs
          // {
            src = serverSrc;
            cargoArtifacts = craneLib.buildDepsOnly commonArgs;
            doCheck = false;
            meta.mainProgram = "oxibooru_server";
          }
        );

        # @see scripts/fetch_ruffle.sh
        ruffle = pkgs.stdenvNoCC.mkDerivation rec {
          pname = "ruffle";
          version = "0.8.0";
          src = pkgs.fetchurl {
            url = "https://registry.npmjs.org/@ruffle-rs/ruffle/-/ruffle-${version}.tgz";
            hash = "sha512-zN3i1HFjSrH0VhdUlz0c5Fd2aVqYz4pgQ4UlmmeJ/GdCcIdgIl4uWOdPwG+LoU/4JuuNAnPecjtoLbgiSTRCCw==";
          };
          installPhase = ''
            runHook preInstall
            mkdir -p $out
            cp ruffle.js *.wasm LICENSE* $out/
            gzip -9 --keep $out/ruffle.js $out/*.wasm
            runHook postInstall
          '';
        };

        # htmx client: server/static served at /static, plus ruffle
        client =
          pkgs.runCommand "oxibooru-client-${(lib.importTOML ./server/Cargo.toml).package.version}" { }
            ''
              cp -r ${./server/static} $out
              chmod u+w $out
              cp -r ${ruffle} $out/ruffle
            '';
      in
      {
        checks = {
          inherit server client;
        };

        packages = {
          inherit server client;
          default = server;
        };

        devShells.default = craneLib.devShell {
          checks = self.checks.${system};
          packages = with pkgs; [
            rust-analyzer
            diesel-cli
            nodejs
            ffmpeg-headless
          ];
          SERVER_PORT = "8080";
          shellHook = ''
            ln -sfn ${ruffle} server/static/ruffle
          '';
        };
      }
    )
    // {
      nixosModules.default = import ./nix/oxibooru.nix self;
    };
}
