### Pending issue reports count every capture across processes (patch release)

Copperpour processes that share a state directory, such as one stdio server
per MCP client, now take turns updating the pending issue-report store. A
failure captured by several processes at once is counted in one report, and a
report removed by `discard_pending_reports` or a `report_issue` send stays
removed. Before, `count` could miss occurrences, one failure could appear as two
pending reports, and a discarded report could reappear. Tool calls and responses
are unchanged. The store directory gains an empty `.lock` file.
