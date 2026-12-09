// SPDX-License-Identifier: MPL-2.0
import { defineConfig } from "astro/config";
import starlight from "@astrojs/starlight";

export default defineConfig({
  site: "https://mattijsf.github.io",
  base: "/rackkit",
  integrations: [
    starlight({
      title: "rackkit",
      description:
        "Cross-platform real-time audio DSP graph engine and effects rack scripted in sandboxed Lua.",
      favicon: "/favicon.svg",
      logo: {
        src: "./src/assets/logo.svg",
      },
      social: [
        { icon: "github", label: "GitHub", href: "https://github.com/mattijsf/rackkit" },
      ],
      editLink: {
        baseUrl: "https://github.com/mattijsf/rackkit/edit/main/docs/",
      },
      customCss: ["./src/styles/custom.css"],
      lastUpdated: true,
      head: [
        { tag: "meta", attrs: { name: "theme-color", content: "#5ce0b8" } },
        { tag: "link", attrs: { rel: "apple-touch-icon", href: "/rackkit/icon-192.png" } },
        {
          tag: "style",
          content:
            "@media (prefers-reduced-motion: no-preference) {" +
            "@view-transition { navigation: auto; }" +
            "header.header { view-transition-name: site-header; }" +
            "#starlight__sidebar { view-transition-name: site-sidebar; }" +
            "::view-transition-group(*) { animation-duration: 0.15s; }" +
            "}",
        },
      ],
      sidebar: [
        {
          label: "Start",
          items: ["introduction", "getting-started", "how-it-works", "examples"],
        },
        {
          label: "Lua Reference",
          items: [
            "lua/plugin-and-params",
            "lua/ui-layout",
            "lua/primitives",
            "lua/limits-and-performance",
          ],
        },
        {
          label: "Embedding & Studio",
          items: ["rust-api", "workbench"],
        },
        {
          label: "Links",
          items: [
            { label: "Launch Studio (Web)", link: "/studio/" },
            { label: "Rust API (rustdoc)", link: "/api/rackkit/" },
            { label: "crates.io/crates/rackkit", link: "https://crates.io/crates/rackkit" },
          ],
        },
      ],
    }),
  ],
});
