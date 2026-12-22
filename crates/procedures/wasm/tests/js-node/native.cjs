// A module that loads a native addon if it can, as many packages do, and
// falls back to JavaScript if not: the error it falls back on.
"use strict";

let loaded;
try {
  loaded = require("./build/Release/native.node");
} catch (error) {
  loaded = error.code;
}
module.exports = loaded;
