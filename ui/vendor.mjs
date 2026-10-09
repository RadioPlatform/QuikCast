import { copyFileSync, mkdirSync } from "node:fs";
mkdirSync(new URL("vendor/", import.meta.url), { recursive: true });
for (const [source, target] of [
  ["dist/css/uikit.min.css", "uikit.min.css"],
  ["LICENSE.md", "UIkit-LICENSE.md"],
]) {
  copyFileSync(
    new URL("node_modules/uikit/" + source, import.meta.url),
    new URL("vendor/" + target, import.meta.url),
  );
}
