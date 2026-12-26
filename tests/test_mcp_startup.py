"""Check imports in a fresh interpreter, independent of test collection order."""

import subprocess
import sys


def test_stdio_discovery_does_not_import_dashboard_or_application(tmp_path):
    subprocess.run(  # noqa: S603 - fixed interpreter and literal test program
        [
            sys.executable,
            "-c",
            """
import sys
from unittest.mock import patch
from alcove.cli import main
from alcove.mcp_server import create_mcp_server

def discover(workspace, home, *, toolset):
    assert toolset == "lite"
    create_mcp_server(workspace, home, toolset)
    for name in (
        "alcove.cli_registry", "alcove.application", "alcove.dashboard_server",
        "alcove.mcp_direct_tools", "alcove.mcp_external_tools", "alcove.mcp_connector_requests",
        "alcove.radars", "alcove.connectors",
    ):
        assert name not in sys.modules, name

with patch("alcove.cli_serve.run_mcp_server", side_effect=discover) as serve:
    assert main(["serve", "--mcp", "--toolset", "lite", "--home", sys.argv[1]]) == 0
    serve.assert_called_once()
""",
            str(tmp_path),
        ],
        check=True,
        timeout=60,
    )
