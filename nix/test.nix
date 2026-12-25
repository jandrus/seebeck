# Three virtual NixOS machines: `rig` is watched, `hub` runs the monitor, and `stranger` is
# not on the list of `rig`. Run it with `nix flake check`.
{
  name = "seebeck";

  nodes = {
    rig =
      { nodes, ... }:
      {
        imports = [ ./module.nix ];
        services.seebeck-node = {
          enable = true;
          openFirewall = true;
          settings.allow_from = [ nodes.hub.networking.primaryIPAddress ];
        };
      };

    hub = {
      imports = [ ./module.nix ];
      services.seebeck-node.enable = true;
      services.seebeck-monitor = {
        enable = true;
        openFirewall = true;
      };
      users.users.alice = {
        isNormalUser = true;
        extraGroups = [ "seebeck" ];
      };
    };

    stranger = { };
  };

  testScript = ''
    import json

    def status(machine, url):
        return machine.succeed(f"curl -s -o /dev/null -w '%{{http_code}}' --max-time 5 {url}")

    start_all()
    rig.wait_for_unit("seebeck-node.service")
    hub.wait_for_unit("seebeck-node.service")
    hub.wait_for_unit("seebeck-monitor.service")
    stranger.wait_for_unit("multi-user.target")

    with subtest("Only the monitor's machine may read a node"):
        assert status(hub, "http://rig:9110/api/v1/telemetry") == "200"
        assert status(stranger, "http://rig:9110/api/v1/telemetry") == "403"

    with subtest("The firewall stays closed unless openFirewall is set"):
        assert status(hub, "http://localhost:9110/api/v1/telemetry") == "200"
        stranger.fail("curl -s --max-time 5 http://hub:9110/api/v1/telemetry")
        assert status(stranger, "http://hub:8080/") == "200"

    with subtest("The node sees the disk, which NixOS mounts more than once"):
        telemetry = json.loads(rig.succeed("curl -s http://localhost:9110/api/v1/telemetry"))
        mounts = [f["path"] for f in telemetry["filesystems"]["items"]]
        print(mounts)
        assert mounts.count("/") == 1 and "/nix/store" not in mounts

    with subtest("NVIDIA's library is looked for where NixOS keeps it"):
        rig.succeed(
            "LD_DEBUG=libs seebeck-node doctor 2>&1"
            " | grep 'trying file=/run/opengl-driver/lib/libnvidia-ml.so'"
        )

    with subtest("Setup keeps to what NixOS manages"):
        said = rig.fail("seebeck-node setup --non-interactive --bind 127.0.0.1:1 2>&1")
        assert "services.seebeck-node.settings" in said, said
        hub.succeed(
            "echo 'a good password' | seebeck setup --non-interactive --admin-user admin"
            " --admin-password-file - --node rig=http://rig:9110"
        )

    with subtest("The monitor reads the node, and its group may ask"):
        hub.wait_until_succeeds("su alice -c 'seebeck hosts --json' | grep '\"online\"'", timeout=60)
        hub.fail("su nobody -s /bin/sh -c 'seebeck hosts --json'")

    with subtest("Both survive a restart of the machine"):
        hub.shutdown()
        hub.start()
        hub.wait_for_unit("seebeck-monitor.service")
        hub.wait_until_succeeds("seebeck hosts --json | grep '\"online\"'", timeout=60)
  '';
}
