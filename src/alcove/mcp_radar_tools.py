from __future__ import annotations

from typing import TYPE_CHECKING, Any

from alcove.mcp_context import McpInvocationContext
from alcove.mcp_registrar import McpToolRegistrar

if TYPE_CHECKING:
    from alcove.radars import RadarModule


def register_mcp_radar_tools(
    registrar: McpToolRegistrar,
    context: McpInvocationContext,
) -> None:
    tool = registrar.tool

    def radar(workspace: str, home: str) -> RadarModule:
        from alcove.radars import RadarModule

        return RadarModule(context.scoped_app(workspace, home).runtime.home)

    @tool
    def alcove_radar_proposal_list(
        status: str = "", home: str = "", workspace: str = ""
    ) -> dict[str, Any]:
        """List governed radar action proposals and their lifecycle states."""
        return radar(workspace, home).proposal_list(status)

    @tool
    def alcove_radar_proposal_get(
        proposal_id: str, home: str = "", workspace: str = ""
    ) -> dict[str, Any]:
        """Inspect one radar proposal, including its run and source provenance."""
        return radar(workspace, home).proposal_get(proposal_id)

    @tool
    def alcove_radar_proposal_generate(
        radar_id: str,
        run_day: str = "",
        action_type: str = "idea",
        home: str = "",
        workspace: str = "",
    ) -> dict[str, Any]:
        """Extract proposals from an existing radar run without fetching or writing targets."""
        return radar(workspace, home).proposal_generate(radar_id, run_day, action_type=action_type)

    @tool
    def alcove_radar_proposal_accept(
        proposal_id: str, home: str = "", workspace: str = ""
    ) -> dict[str, Any]:
        """Confirm a pending radar proposal through the existing task/idea/prompt write path."""
        return context.scoped_app(workspace, home).global_home.radar_proposal_accept_payload(
            proposal_id
        )

    @tool
    def alcove_radar_proposal_reject(
        proposal_id: str, home: str = "", workspace: str = ""
    ) -> dict[str, Any]:
        """Reject a pending radar proposal."""
        return radar(workspace, home).proposal_resolve(proposal_id, "rejected")

    @tool
    def alcove_radar_proposal_defer(
        proposal_id: str, home: str = "", workspace: str = ""
    ) -> dict[str, Any]:
        """Defer a pending radar proposal for later review."""
        return radar(workspace, home).proposal_resolve(proposal_id, "deferred")
