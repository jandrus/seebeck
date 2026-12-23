import { html } from "../dom";
import type { View } from "../view";

export const agents: View = {
  title: "Agents",
  frame: () => html`<div class="content"><section class="panel">
    <div class="panel-header"><h2 class="panel-title">Reading the fleet from scripts and AI agents</h2></div>
    <div class="form-section">
      <p class="panel-sub">All of these only read. The first two work on the monitor's own machine and need no password, but your
        user must be in the <code>seebeck</code> group: <code>sudo usermod -aG seebeck $USER</code>, then sign in again.</p>
      <div class="card-box"><h4>Command line</h4>
        <div class="code-block">seebeck status --json
seebeck host rig-01 --json
seebeck history rig-01 --metric gpu_temp_c --gpu 0 --window 1h --json
seebeck history rig-01 --metric disk_used_pct --disk /data --window 7d --json
seebeck disks --json       # local file systems and NVMe drives
seebeck check              # exit code 0 healthy, 10 degraded, 11 critical, 1 unknown
seebeck schema             # JSON Schema of every answer
seebeck skill install      # adds an agent skill to ~/.agents/skills</div></div>
      <div class="card-box"><h4>MCP server</h4>
        <div class="code-block">{ "mcpServers": { "seebeck": { "command": "seebeck", "args": ["mcp"] } } }</div></div>
      <div class="card-box"><h4>HTTP</h4>
        <div class="code-block">GET ${location.origin}/api/v1/summary
GET ${location.origin}/api/v1/hosts
GET ${location.origin}/api/v1/gpus
GET ${location.origin}/api/v1/disks
GET ${location.origin}/api/v1/alerts?state=firing
GET ${location.origin}/llms.txt        # instructions for agents
GET ${location.origin}/openapi.json    # every endpoint</div>
        <p class="panel-sub">These follow the same rule as this dashboard: without an account they answer only while anyone may view it.</p></div>
    </div>
  </section></div>`,
};
