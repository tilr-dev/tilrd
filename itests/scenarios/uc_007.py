"""UC-007: install both programs by hand from the CDN layout, then attach with tilr."""

from pathlib import Path

from tt import USER_PATH, T, case


@case(spec=["installation/manual-install-from-the-cdn"])
def a_manual_install_from_the_cdn_layout_runs(t: T):
    """The README's latest/archive/tar steps install a working client and server."""
    t.need("procfs")
    user = t.user()
    extra_group = f"{user.name}-extra"
    t.run("groupadd", extra_group, check=True)
    t.run("usermod", "-aG", extra_group, user.name, check=True)
    login_groups = user.run("python3", "-c", "import os; print(*os.getgroups())", check=True)
    expected_groups = sorted(map(int, login_groups.out.split()))
    user.prompt()
    cdn = t.cdn()
    version = t.manifest()["version"]
    archive = cdn.publish(version)
    bin = user.home / ".local/bin"
    path = f"{bin}:{USER_PATH}"

    result = user.sh(
        "set -euo pipefail\n"
        "mkdir -p \"$HOME/.local/bin\"\n"
        f"platform={cdn.platform}\n"
        f"version=$(curl -fsSL \"{cdn.url}/releases/$platform/latest\")\n"
        f"curl -fsSL \"{cdn.url}/releases/$version/tilr-$version-$platform.tar.gz\" |\n"
        "  tar -xz -C \"$HOME/.local/bin\" tilrd tilr\n",
        env={"PATH": path},
    )
    t.eq(result.code, 0, f"manual download and extraction:\n{result.text}")
    t.eq(cdn.requests, [f"/releases/{cdn.platform}/latest", cdn.path(archive)],
         "latest and its archive were fetched from the CDN")

    t.installed_release(bin, archive, user)

    login_env = user.env(PATH=path)
    client = t.session("env", "-i", *(f"{key}={value}" for key, value in login_env.items()),
                       str(bin / "tilr"), user=user.uid, name="installed tilr")
    client.prompt()
    proc = Path(f"/proc/{t.one_tilrd_of(user, bin).pid}")
    t.eq(proc.stat().st_gid, user.gid, "the installed server uses the installing user's primary group")
    status = dict(line.split(":", 1) for line in (proc / "status").read_text().splitlines())
    t.eq(sorted(map(int, status["Groups"].split())), expected_groups,
         "the installed server has the same supplementary groups as a login")
    user.run(str(bin / "tilr"), "kill-server", env={"PATH": path}, check=True)
    client.expect(r"\[tilrd stopped\]")
    t.eq(client.wait_exit(), 0, "the attached client exits after stopping the server")
