### `export_manufacturing_package` warns about files it did not write (minor release)

When `output_dir` or its `gerbers` folder already holds files that the run does
not write, such as a Gerber of a removed layer, `warnings` has one more entry. It
gives their number and names up to 20 of them, relative to `output_dir`. Other
subfolders are not checked.

The files stay in place. `complete`, `files` and the error of an incomplete
package do not depend on this warning, but `summary` counts it. Do not upload the
named files with the package, or export to an empty folder.
