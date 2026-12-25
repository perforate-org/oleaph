// `String.prototype.normalize`, which an app's engine has not.

import * as tables from "./normal.mjs";
import { normalizeOf } from "./normalize-of.mjs";

Object.defineProperty(String.prototype, "normalize", { value: normalizeOf(tables), writable: true, configurable: true });
