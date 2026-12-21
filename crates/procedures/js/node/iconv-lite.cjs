// iconv-lite for an Oleaph app: the encodings TextDecoder knows, under
// iconv-lite's interface, without its tables of other encodings.
"use strict";

const { Buffer } = require("buffer");

const LABELS = {
  ascii: "latin1",
  binary: "latin1",
  iso88591: "latin1",
  latin1: "latin1",
  ucs2: "utf-16le",
  unicode11utf8: "utf-8",
  usascii: "latin1",
  utf16le: "utf-16le",
  utf8: "utf-8",
};

function label(encoding) {
  return LABELS[String(encoding).toLowerCase().replace(/[^0-9a-z]/g, "")];
}

function known(encoding) {
  const name = label(encoding);
  if (name === undefined) {
    // The message raw-body reads as "not supported".
    throw new Error(`Encoding not recognized: '${encoding}'`);
  }
  return name;
}

exports.encodingExists = (encoding) => label(encoding) !== undefined;

exports.getDecoder = (encoding) => {
  const decoder = new TextDecoder(known(encoding));
  return {
    write: (chunk) => decoder.decode(chunk, { stream: true }),
    end: () => decoder.decode(),
  };
};

exports.decode = (bytes, encoding) => new TextDecoder(known(encoding)).decode(bytes);

exports.encode = (text, encoding) => {
  const name = known(encoding);
  return Buffer.from(text, name === "utf-8" ? "utf8" : name === "latin1" ? "latin1" : "utf16le");
};
