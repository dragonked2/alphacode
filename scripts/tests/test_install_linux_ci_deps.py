import importlib.util
from pathlib import Path
from unittest.mock import patch

import pytest


spec = importlib.util.spec_from_file_location(
    "install_linux_ci_deps", Path(__file__).parents[1] / "install-linux-ci-deps.py"
)
installer = importlib.util.module_from_spec(spec)
spec.loader.exec_module(installer)


@pytest.mark.parametrize("source", [
    "/etc/apt/sources.list.d/ubuntu.sources",
    "/etc/apt/sources.list",
])
def test_only_selected_ubuntu_sources_are_used_for_update_and_install(source):
    with patch.object(Path, "is_file", lambda path: path.as_posix() == source):
        with patch.object(installer.subprocess, "run") as run:
            installer.install()
    assert run.call_count == 2
    for call in run.call_args_list:
        args = call.args[0]
        assert f"Dir::Etc::sourcelist={source}" in args
        assert "Dir::Etc::sourceparts=-" in args
        assert not any("allow-unauthenticated" in arg or "trusted=yes" in arg for arg in args)
        assert call.kwargs == {"check": True}
    assert run.call_args_list[0].args[0][-1] == "update"
    assert run.call_args_list[1].args[0][-1] == "libxkbcommon-dev"


def test_missing_distro_sources_fail_before_running_apt():
    with patch.object(Path, "is_file", return_value=False):
        with patch.object(installer.subprocess, "run") as run:
            with pytest.raises(RuntimeError, match="No Ubuntu package source"):
                installer.install()
    run.assert_not_called()
