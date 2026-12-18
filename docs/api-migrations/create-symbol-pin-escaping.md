### `create_symbol` escapes pin names and numbers (patch release)

A double quote in a pin `name` or `number` could break the library, and a
literal `\n` could be read back as a newline. Pass the intended pin text
as a JSON string. Remove any extra S-expression escaping you added to work
around this.
