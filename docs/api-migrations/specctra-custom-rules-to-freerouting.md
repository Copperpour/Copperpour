### The Specctra round trip hands a project's custom rules to Freerouting (minor release)

`export_specctra_dsn` no longer refuses a `.kicad_dru` with a rule a route could break:
`custom DRC rules are not carried to the router, so Copperpour cannot vouch for routes
against them: <path> (rule '<name>' has a '<type>' constraint, which a route can break)`.
The DSN still carries none of its rules. The export lists them in a new
`custom_rules_for_router` array and records them, with the file's SHA-256, under
`custom_rules_for_router` in the reverse manifest. `custom_rules_not_carried` still lists
the rules of a file whose every rule binds only pads, as before. A file that does not
parse is still refused, `plan_blocked`, and its message no longer ends "For valid rules
the router cannot carry, route in KiCad." This holds for every `native_bridge_mode`.

`route_specctra_dsn` uploads the project's rules file, the `.kicad_dru` named like the
`.kicad_pro` it reads, unchanged, when the Freerouting JAR lists `upload_job_kicad_file`;
Freerouting reads it as the job's rules. A file whose every rule binds only pads is
uploaded too. Freerouting 2.6.0 and earlier do not list the tool
(freerouting/freerouting#1278 adds it). With a JAR that does not:

- a file with a rule a route could break is refused before a job is created:
  `plan_blocked`, `this Freerouting cannot take the custom rules file <path> ...`. Route
  with a Freerouting that lists the tool, or route in KiCad. A DSN written by KiCad's own
  exporter for such a project was routed without its rules before; it is now refused too.
- a file whose every rule binds only pads is not sent, as before, and is named in
  `project_rules.not_applied`.

A rules file that does not parse is refused before Freerouting starts, whatever the JAR,
as the export refuses it: `plan_blocked`, `the custom rules file <path> does not parse:
<fault>`; one that is not UTF-8 is `malformed_file`. As in the export, the check knows no
board layer names, so a rule naming a renamed layer, or holding a text variable, is one
that does not parse. With no project read, no rules file is read either. `project_rules`
in the answer gains `custom_rules_path`, the file found, or null. A file Freerouting
cannot read ends the call with Freerouting's answer, before the job starts.

The reverse manifest moves to schema 10, which every export now writes. A Copperpour
release from before this change refuses a schema 10 manifest: export and import with the
same release. A manifest of an earlier schema still imports. `plan_specctra_ses_import`
and `apply_specctra_ses` refuse a session once the recorded file has changed or is gone
(`stale_target`), and the candidate DRC checks every rule under it.
