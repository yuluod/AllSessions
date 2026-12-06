import js from "@eslint/js";
import globals from "globals";

const translationKeys = {
  create(context) {
    return {
      'VariableDeclarator[id.name="DICT"]'(node) {
        const locales = ["zh", "en"];
        const entries = locales.map((locale) => {
          const section = node.init?.properties?.find(
            (property) => (property.key?.name ?? property.key?.value) === locale
          );
          const properties = section?.value?.properties;
          if (
            !properties?.every((property) => property.key && !property.computed)
          ) {
            context.report({ node, message: `${locale} 文案需要使用静态键。` });
            return null;
          }
          return new Map(
            properties.map((entry) => [
              entry.key.name ?? entry.key.value,
              entry,
            ])
          );
        });
        if (entries.includes(null)) return;

        for (const [index, dictionary] of entries.entries()) {
          const other = 1 - index;
          for (const [key, entry] of dictionary) {
            if (!entries[other].has(key)) {
              context.report({
                node: entry,
                message: `缺少 ${locales[other]} 文案：${key}`,
              });
            }
          }
        }
      },
    };
  },
};

export default [
  js.configs.recommended,
  {
    files: ["scripts/**/*.js", "scripts/**/*.mjs"],
    languageOptions: {
      ecmaVersion: 2024,
      sourceType: "module",
      globals: { ...globals.node },
    },
  },
  {
    files: ["public/**/*.js"],
    languageOptions: {
      ecmaVersion: 2024,
      sourceType: "module",
      globals: { ...globals.browser },
    },
    rules: {
      "no-restricted-globals": [
        "error",
        {
          globals: ["fetch", "XMLHttpRequest", "WebSocket", "EventSource"].map(
            (name) => ({
              name,
              message: "应用数据请求使用 Tauri IPC 的 fetchJson。",
            })
          ),
          checkGlobalObject: true,
        },
      ],
    },
  },
  {
    files: ["public/i18n.js"],
    plugins: { local: { rules: { "translation-keys": translationKeys } } },
    rules: { "local/translation-keys": "error" },
  },
  {
    files: ["public/app/controllers.js"],
    rules: {
      "no-restricted-imports": [
        "error",
        {
          patterns: [
            {
              group: ["**/app.js", "**/data.js", "**/navigation.js"],
              message: "从应用入口注入数据刷新与导航回调。",
            },
          ],
        },
      ],
    },
  },
  {
    files: ["test/**/*.js"],
    languageOptions: {
      ecmaVersion: 2024,
      sourceType: "module",
      globals: { ...globals.node },
    },
  },
];
