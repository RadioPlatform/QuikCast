export default [
  {
    files: ["**/*.js", "**/*.mjs"],
    languageOptions: {
      ecmaVersion: "latest",
      sourceType: "module",
      globals: Object.fromEntries(
        [
          "document",
          "window",
          "Node",
          "URL",
          "fetch",
          "AbortSignal",
          "location",
          "localStorage",
          "navigator",
          "confirm",
          "setTimeout",
          "clearTimeout",
          "console",
        ].map((name) => [name, "readonly"]),
      ),
    },
    rules: {
      "no-unused-vars": "error",
      "no-undef": "error",
      "no-unreachable": "error",
      "no-constant-condition": "error",
    },
  },
];
