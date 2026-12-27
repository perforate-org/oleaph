/** shadcn/ui's neutral theme as it is, at shadcn/ui's own sizes: 36-point controls, 24-point card padding. */
import { defineTheme } from "../lib/ui/schema";
import { shadcn } from "./shadcn";

export const oleaph = defineTheme({
  id: "oleaph",
  label: "Oleaph",
  extends: shadcn.spec,
  seeds: { controlHeight: { pointer: 36, touch: 44 } },
  metrics: { density: { pointer: { pad: 24, gap: 20 }, touch: { pad: 16, gap: 16 } } },
});

export default oleaph;
