// depd for an Oleaph app: depd reads V8's call sites, which the app's
// engine has not; deprecations are not reported.
"use strict";

function depd() {
  function deprecate() {}
  deprecate.function = (fn) => fn;
  deprecate.property = () => {};
  return deprecate;
}

module.exports = depd;
