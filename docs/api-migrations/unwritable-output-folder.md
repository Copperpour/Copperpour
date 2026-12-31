### DRC, PCB sync, and SES import refuse unwritable output folders early (patch release)

`run_drc`, `get_drc_violations`, `update_pcb_from_schematic`, and `apply_specctra_ses`
now check the `output` (or `candidate_output_path`) folder with a temporary file before
any work starts. Permission, read-only, or file-in-the-way errors return
`invalid_argument` on that argument (`outcome.status: "failed"` for the DRC tools and
`update_pcb_from_schematic`); other check errors return `handler_error`.

Before this change, those calls refilled and saved the board, planned or applied the
sync, or committed and rolled back the SES import first. The sync dry run and SES import
also returned `handler_error` instead of `invalid_argument`.

A missing folder is now created upfront and can remain empty if the call is refused later;
write failures after work completes are reported as before. Choose a writable folder and
call again. Arguments and successful responses are unchanged.
