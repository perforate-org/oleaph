// node:zlib for an Oleaph app: none of it is there, so a compressed body
// is refused when middleware asks to inflate it.
"use strict";

function unavailable(name) {
  return () => {
    const error = new Error(`zlib.${name} is not available in Oleaph apps`);
    error.code = "ERR_OLEAPH_UNAVAILABLE";
    throw error;
  };
}

for (const name of [
  "createBrotliCompress",
  "createBrotliDecompress",
  "createDeflate",
  "createGunzip",
  "createGzip",
  "createInflate",
  "deflateSync",
  "gunzipSync",
  "gzipSync",
  "inflateSync",
]) {
  exports[name] = unavailable(name);
}
exports.constants = {};
