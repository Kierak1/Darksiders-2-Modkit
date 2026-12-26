$ErrorActionPreference = "Stop"
$root = Split-Path -Parent $PSScriptRoot
$env:IDA_MCP_STATE_DIR = Join-Path $root "ida\mcp-state"
$env:IDA_NEXUS_STATE_DIR = Join-Path $root "ida\nexus-state"
$server = Join-Path $root "ida\ida-mcp-env\Scripts\ida-mcp.exe"
$database = Join-Path $root "ida\Darksiders2.exe.i64"
& $server http --host 127.0.0.1 --port 13337 --database $database --agent darksiders2-modkit
