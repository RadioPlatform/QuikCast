// The built files are checked in so Rust builds never require Node. This confirms they
// are complete and that nothing in them would load from another host.
import { readFileSync } from "node:fs";

const read = (name) => readFileSync(new URL(name, import.meta.url));
// The status page header links to the project; nothing else may leave the server.
const REPOSITORY = "https://github.com/RadioPlatform/QuikCast";

for (const name of ["login.html", "operator.html", "public.html"]) {
  const html = read(name).toString();
  for (const asset of ["/console/app.js", "/console/style.css"])
    if (!html.includes(asset))
      throw new Error(`${name} does not load ${asset}`);
  if (/https?:/i.test(html)) throw new Error("External reference: " + name);
  if (/<script(?![^>]*\ssrc=)|<style|\sstyle=|\son\w+=/i.test(html))
    throw new Error(
      "Inline script or style, which the page policy blocks: " + name,
    );
}
const css = read("dist/style.css").toString();
if (/@import|url\(\s*["']?(?:https?:|\/\/|data:)/i.test(css))
  throw new Error("External reference: style.css");
const js = read("dist/app.js").toString();
if (!js.includes(REPOSITORY)) throw new Error("The project link is missing");
for (const font of ["dist/geist.woff2", "dist/geist-mono.woff2"])
  if (read(font).subarray(0, 4).toString() !== "wOF2")
    throw new Error("Not a font: " + font);
console.log(
  `Embedded assets verified: app.js ${Math.round(js.length / 1024)} KiB, style.css ${Math.round(css.length / 1024)} KiB`,
);
