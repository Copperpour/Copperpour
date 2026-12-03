### Blocked JLCPCB upload preflight returns a structured error (minor release)

`generate_jlcpcb_order_link` returns `plan_blocked` when an incomplete
package, a DRC execution error, missing unconnected-item evidence, DRC
errors, or an unmeasurable board outline prevents it from attempting
the upload. `error.operation` names
`generate_jlcpcb_order_link`, and `error.reasons` and `message` report the
same diagnostic as `reason`.

The response keeps `isError: true`, `uploaded: false`, `upload_outcome:
"not_sent"`, and any existing warning or DRC details. The refusal means
nothing was sent to the order endpoint. Local export and staging may
already have run. Transmission and quote-link errors keep their existing
responses.
