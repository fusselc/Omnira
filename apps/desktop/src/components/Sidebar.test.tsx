import { renderToStaticMarkup } from "react-dom/server";
import { describe, expect, it } from "vitest";
import { Sidebar } from "./Sidebar";

describe("Sidebar", () => {
  const html = renderToStaticMarkup(
    <Sidebar active="chat" onSelect={() => undefined} />,
  );

  it("lists exactly the active screens, in order", () => {
    const labels = [...html.matchAll(/<button[^>]*>(.*?)<\/button>/g)].map((m) =>
      m[1].replace(/<svg.*?<\/svg>/g, ""),
    );
    expect(labels).toEqual([
      "Chat",
      "Create",
      "Models",
      "Settings",
      "Advanced Diagnostics",
    ]);
  });

  it("names no runtime variant", () => {
    expect(html).not.toMatch(/Vulkan|CUDA|\bCPU\b|\bGPU\b/i);
  });
});
