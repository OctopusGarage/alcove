# Alcove native MCP entry

The native entry is optional for Unix source installations. It uses only this
checkout. The regular installation and client configuration remain usable.
Discovery uses the live FastMCP server, including resources and prompts. The lite toolset skips connector registration and loads the radar implementation on its first use.

From the repository root with stable Rust, Python 3.9+ and project prerequisites
installed, run

```sh
uv sync
tools/mcp-stdio/build
python3 -B tools/mcp-stdio/tests/stdio.py -v
```

Set the client command to the absolute path of `tools/mcp-stdio/run`.
Use the original arguments after `alcove serve --mcp`, such as `--toolset lite --home ~/.alcove`.
To roll back, restore the original client command and arguments and reconnect
when idle. The script also falls back to the regular backend when the native
binary is absent.

## Session behavior

Each client keeps its own working directory, environment, stdin and stdout.
The backend is released after 12 idle seconds following discovery or 600 idle
seconds after a business call. Outstanding requests, subscriptions, tasks and
server messages prevent idle shutdown. Waking a legacy session replays the
handshake only. Modern requests carry their own protocol information. No
business call is retried, including after an unexpected child exit.

The Rust transport and subprocess tests are vendored here so a source checkout
can build and test independently. Update the lockfile with the sources. Keep
the project-specific build and run scripts local to this repository.
