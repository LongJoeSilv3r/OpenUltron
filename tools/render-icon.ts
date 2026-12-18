// Renders tools/icon.svg to a 1024px PNG for `tauri icon`.
import { Resvg } from "@resvg/resvg-js";
import { readFileSync, writeFileSync } from "node:fs";

const [src, out] = process.argv.slice(2);
const png = new Resvg(readFileSync(src, "utf8"), { fitTo: { mode: "width", value: 1024 } }).render().asPng();
writeFileSync(out, png);
console.log(`wrote ${out} (${png.length} bytes)`);
