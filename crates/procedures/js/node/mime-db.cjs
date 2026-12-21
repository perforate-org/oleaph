// mime-db for an Oleaph app, as oleaph-js packs it: a line for each type,
// "type extensions charset compressible source", unpacked when the app
// loads it.
"use strict";

module.exports = function unpacked(packed) {
  const db = {};
  for (const line of packed.split("\n")) {
    const [type, extensions, charset, compressible, source] = line.split(" ");
    const entry = {};
    if (source !== "") {
      entry.source = source;
    }
    if (charset !== "") {
      entry.charset = charset;
    }
    if (compressible !== "") {
      entry.compressible = compressible === "1";
    }
    if (extensions !== "") {
      entry.extensions = extensions.split(",");
    }
    db[type] = entry;
  }
  return db;
};
