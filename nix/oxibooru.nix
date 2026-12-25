self:
{
  config,
  pkgs,
  lib,
  ...
}:
let
  cfg = config.services.oxibooru;

  inherit (pkgs.stdenv.hostPlatform) system;
  packages = self.packages.${system};

  tomlFormat = pkgs.formats.toml { };
  configFile = tomlFormat.generate "oxibooru-config.toml" (
    lib.recursiveUpdate { data_dir = cfg.dataDir; } cfg.settings
  );

  mkString =
    default:
    lib.mkOption {
      type = lib.types.str;
      inherit default;
    };
  mkPort =
    default:
    lib.mkOption {
      type = lib.types.ints.unsigned;
      inherit default;
    };
in
with lib;
{
  options.services.oxibooru = {
    enable = mkEnableOption "oxibooru image board";
    port = mkPort 6666;

    stateDirName = mkString "oxibooru";
    stateDir = mkString "/var/lib/${cfg.stateDirName}";
    dataDir = mkString "${cfg.stateDir}/data";
    user = mkString "oxibooru";
    group = mkString "oxibooru";
    database.port = mkPort 5432;
    database.name = mkString "oxibooru";

    secretsFile = mkOption {
      type = types.path;
      description = "TOML with top-level password_secret and content_secret, prepended to the generated config";
    };

    settings = mkOption {
      type = tomlFormat.type;
      default = { };
      description = "config.toml overrides";
    };

    nginx = {
      enable = mkEnableOption "client behind nginx";
      virtualHost = mkString "oxibooru";
      port = mkPort 3000;
    };
  };

  config = mkIf cfg.enable {
    systemd.services.oxibooru = {
      description = "oxibooru server";
      after = [
        "network.target"
        "postgresql.target"
      ];
      requires = [ "postgresql.target" ];
      wantedBy = [ "multi-user.target" ];
      unitConfig.RequiresMountsFor = [ cfg.dataDir ];
      # secrets on top of file, before dist and config set in this module
      script = ''
        cat "$CREDENTIALS_DIRECTORY/secrets" ${configFile} > "$RUNTIME_DIRECTORY/config.toml"
        # static ffmpeg, see server/Dockerfile
        exec ${getExe packages.server} \
          --config-path="$RUNTIME_DIRECTORY/config.toml" \
          --ffmpeg-path=${getExe pkgs.ffmpeg-headless}
      '';
      serviceConfig = {
        Type = "simple";
        User = cfg.user;
        Group = cfg.group;
        StateDirectory = cfg.stateDirName;
        StateDirectoryMode = "0750";
        RuntimeDirectory = cfg.stateDirName;
        RuntimeDirectoryMode = "0700";
        LoadCredential = [ "secrets:${cfg.secretsFile}" ];
        UMask = "0027";
      };
      environment = {
        SERVER_PORT = toString cfg.port;
        POSTGRES_HOST = "/run/postgresql";
        POSTGRES_PORT = toString cfg.database.port;
        POSTGRES_USER = cfg.user;
        POSTGRES_PASSWORD = "";
        POSTGRES_DB = cfg.database.name;
      };
    };

    systemd.tmpfiles.rules = [
      "d ${cfg.dataDir} 0750 ${cfg.user} ${cfg.group} -"
    ];

    services.postgresql = {
      ensureDatabases = [ cfg.database.name ];
      ensureUsers = [
        {
          name = cfg.user;
          ensureDBOwnership = true;
        }
      ];
    };

    users.groups.${cfg.group} = { };
    users.users.${cfg.user} = {
      isSystemUser = true;
      group = cfg.group;
      home = cfg.stateDir;
    };

    users.users.nginx.extraGroups = mkIf cfg.nginx.enable [ cfg.group ];

    services.nginx = mkIf cfg.nginx.enable {
      enable = true;
      appendHttpConfig = ''
        types { image/jxl jxl; }
      '';
      upstreams.oxibooru.servers."127.0.0.1:${toString cfg.port}" = { };
      virtualHosts.${cfg.nginx.virtualHost} = {
        # avoid default port 80
        listen = [
          {
            addr = "127.0.0.1";
            inherit (cfg.nginx) port;
          }
        ];
        locations = {
          "~ ^/(docs|apidoc)".proxyPass = "http://oxibooru";
          "~ ^/api$".return = "302 /api/";
          # proxy from $request_uri, not the location capture: it keeps percent-encoding and the query string
          "~ ^/api/(.*)$".extraConfig = ''
            tcp_nodelay on;

            add_header 'Access-Control-Allow-Origin' '*';
            if ($request_method = 'OPTIONS') {
              add_header 'Access-Control-Allow-Methods' 'GET, POST, PUT, DELETE, OPTIONS';
              add_header 'Access-Control-Allow-Headers' 'Authorization, Content-Type';
              return 200;
            }

            client_max_body_size 8G;

            gzip on;
            gzip_comp_level 3;
            gzip_min_length 20;
            gzip_proxied expired no-cache no-store private auth;
            gzip_types text/plain application/json;

            if ($request_uri ~* "/api/(.*)") {
              proxy_pass http://oxibooru/$1;
            }

            error_page 500 502 503 504 @badproxy;
          '';
          "~ ^/data/posts/[^/]+$" = {
            proxyPass = "http://oxibooru";
            extraConfig = ''
              rewrite ^/data/posts/(.+)$ /legacy/redirect/$1 break;
            '';
          };
          "/data/" = {
            alias = "${cfg.dataDir}/";
            extraConfig = ''
              sendfile on;
              tcp_nopush on;
              tcp_nodelay on;

              error_page 403 @unauthorized;
              error_page 404 @notfound;
            '';
          };
          "/" = {
            root = packages.client;
            tryFiles = "$uri /index.htm";
            extraConfig = ''
              sendfile on;
              tcp_nopush on;
              tcp_nodelay on;

              gzip_static on;
              gzip_proxied expired no-cache no-store private auth;
            '';
          };
          "@unauthorized".extraConfig = ''
            default_type text/plain;
            return 403 "Unauthorized";
          '';
          "@notfound".extraConfig = ''
            default_type text/plain;
            return 404 "Not Found";
          '';
          "@badproxy".extraConfig = ''
            default_type text/plain;
            return 502 "Failed to connect to oxibooru REST API";
          '';
        };
      };
    };
  };
}
