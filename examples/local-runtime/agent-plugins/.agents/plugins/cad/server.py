from pathlib import Path

from fastmcp import FastMCP

mcp = FastMCP("cad")


@mcp.tool
def search(query: str) -> list[str]:
    """Find drawing checklist items containing the query."""
    lines = Path(__file__).with_name("checklist.txt").read_text(encoding="utf-8").splitlines()
    return [line for line in lines if query.casefold() in line.casefold()]


if __name__ == "__main__":
    mcp.run()
