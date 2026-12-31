import { beforeEach, describe, expect, it, vi } from "vitest";

const mocks = vi.hoisted(() => ({
  openExternalUrl: vi.fn(),
}));

vi.mock("./workspaceClient", async (importOriginal) => {
  const actual = await importOriginal<typeof import("./workspaceClient")>();
  return {
    ...actual,
    openExternalUrl: mocks.openExternalUrl,
  };
});

import {
  GITHUB_ISSUES_NEW_URL,
  buildBugReportUrl,
  buildFeatureRequestUrl,
  formatAppVersion,
  openBugReport,
  openFeatureRequest,
  resolveFeedbackArea,
  type FeedbackArea,
} from "./githubFeedback";

interface ParsedIssueTemplate {
  name?: string;
  labels?: string[];
  body?: Array<{
    type?: string;
    id?: string;
    attributes?: {
      options?: string[];
    };
  }>;
}

const ALL_FEEDBACK_AREAS: FeedbackArea[] = [
  "Files",
  "Docs",
  "Finance",
  "3D Printing",
  "Chat",
  "Automations",
  "MCP / AI",
  "Settings",
  "Other",
];

async function readIssueTemplateFile(fileName: string): Promise<string> {
  const fsId = "node:fs";
  const pathId = "node:path";
  const urlId = "node:url";

  const fsMod = (await import(/* @vite-ignore */ fsId)) as {
    readFileSync: (path: string, encoding: "utf8") => string;
  };
  const pathMod = (await import(/* @vite-ignore */ pathId)) as {
    dirname: (path: string) => string;
    resolve: (...segments: string[]) => string;
  };
  const urlMod = (await import(/* @vite-ignore */ urlId)) as {
    fileURLToPath: (url: string) => string;
  };

  const currentDir = pathMod.dirname(urlMod.fileURLToPath(import.meta.url));
  const templatePath = pathMod.resolve(
    currentDir,
    "../../../../../.github/ISSUE_TEMPLATE",
    fileName,
  );
  return fsMod.readFileSync(templatePath, "utf8");
}

async function parseYaml(yamlText: string): Promise<unknown> {
  const moduleId = "node:module";
  const moduleMod = (await import(/* @vite-ignore */ moduleId)) as {
    createRequire: (url: string) => (specifier: string) => unknown;
  };
  const requireFn = moduleMod.createRequire(import.meta.url);
  const jsYaml = requireFn("js-yaml") as {
    load: (content: string) => unknown;
  };
  return jsYaml.load(yamlText);
}

describe("githubFeedback", () => {
  beforeEach(() => {
    mocks.openExternalUrl.mockReset();
    mocks.openExternalUrl.mockResolvedValue(undefined);
  });

  it("maps every navigation id to the matching GitHub issue template area", () => {
    expect(resolveFeedbackArea("files")).toBe("Files");
    expect(resolveFeedbackArea("docs")).toBe("Docs");
    expect(resolveFeedbackArea("finance")).toBe("Finance");
    expect(resolveFeedbackArea("slicer")).toBe("3D Printing");
    expect(resolveFeedbackArea("talk")).toBe("Chat");
    expect(resolveFeedbackArea("automation")).toBe("Automations");
    expect(resolveFeedbackArea("mcp")).toBe("MCP / AI");
    expect(resolveFeedbackArea("settings")).toBe("Settings");
    expect(resolveFeedbackArea("unknown")).toBe("Other");
    expect(resolveFeedbackArea(undefined)).toBe("Other");
  });

  it("normalizes app version prefix case-insensitively without double-prefixing", () => {
    expect(formatAppVersion("0.1.0")).toBe("v0.1.0");
    expect(formatAppVersion("v0.1.0")).toBe("v0.1.0");
    expect(formatAppVersion("V0.2.0")).toBe("v0.2.0");
    expect(formatAppVersion("vv0.2.0")).toBe("v0.2.0");
    expect(formatAppVersion("  1.2.3  ")).toBe("v1.2.3");
    expect(formatAppVersion("v")).toBe("");
    expect(formatAppVersion("   ")).toBe("");
  });

  it("builds a pre-filled bug report URL targeting the bug_report.yml form", () => {
    const url = new URL(
      buildBugReportUrl({
        appVersion: "0.2.1",
        platform: "windows",
        activeNav: "slicer",
      }),
    );

    expect(`${url.origin}${url.pathname}`).toBe(GITHUB_ISSUES_NEW_URL);
    expect(url.searchParams.get("template")).toBe("bug_report.yml");
    expect(url.searchParams.get("labels")).toBe("bug");
    expect(url.searchParams.get("area")).toBe("3D Printing");
    expect(url.searchParams.get("app_version")).toBe("v0.2.1");
    expect(url.searchParams.get("platform")).toBe("windows");
  });

  it("builds a pre-filled feature request URL targeting the feature_request.yml form", () => {
    const url = new URL(
      buildFeatureRequestUrl({
        appVersion: "v0.2.1",
        platform: "macos",
        activeNav: "docs",
      }),
    );

    expect(`${url.origin}${url.pathname}`).toBe(GITHUB_ISSUES_NEW_URL);
    expect(url.searchParams.get("template")).toBe("feature_request.yml");
    expect(url.searchParams.get("labels")).toBe("enhancement");
    expect(url.searchParams.get("area")).toBe("Docs");
    expect(url.searchParams.get("app_version")).toBe("v0.2.1");
    expect(url.searchParams.get("platform")).toBeNull();
  });

  it("omits empty appVersion and platform query parameters", () => {
    const bugUrl = new URL(
      buildBugReportUrl({
        appVersion: "   ",
        platform: "   ",
        activeNav: "files",
      }),
    );
    expect(bugUrl.searchParams.get("app_version")).toBeNull();
    expect(bugUrl.searchParams.get("platform")).toBeNull();

    const featureUrl = new URL(
      buildFeatureRequestUrl({
        appVersion: "v",
        platform: "",
      }),
    );
    expect(featureUrl.searchParams.get("app_version")).toBeNull();
    expect(featureUrl.searchParams.get("area")).toBe("Other");
  });

  it("opens the external browser with the constructed GitHub URLs", async () => {
    await openBugReport({
      appVersion: "0.1.0",
      platform: "windows",
      activeNav: "files",
    });
    expect(mocks.openExternalUrl).toHaveBeenCalledTimes(1);
    expect(mocks.openExternalUrl.mock.calls[0]?.[0]).toContain(
      "template=bug_report.yml",
    );

    await openFeatureRequest({
      appVersion: "0.1.0",
      platform: "windows",
      activeNav: "talk",
    });
    expect(mocks.openExternalUrl).toHaveBeenCalledTimes(2);
    expect(mocks.openExternalUrl.mock.calls[1]?.[0]).toContain(
      "template=feature_request.yml",
    );
  });

  it("parses GitHub issue form YAML files and keeps field IDs and area options in sync", async () => {
    const config = (await parseYaml(
      await readIssueTemplateFile("config.yml"),
    )) as { blank_issues_enabled?: boolean };
    expect(config.blank_issues_enabled).toBe(true);

    const bugTemplate = (await parseYaml(
      await readIssueTemplateFile("bug_report.yml"),
    )) as ParsedIssueTemplate;
    expect(bugTemplate.labels).toContain("bug");

    const bugFieldIds = new Set(
      (bugTemplate.body ?? []).map((item) => item.id).filter(Boolean),
    );
    const bugUrl = new URL(
      buildBugReportUrl({
        appVersion: "0.1.0",
        platform: "windows",
        activeNav: "files",
      }),
    );
    for (const key of ["area", "app_version", "platform"]) {
      expect(bugUrl.searchParams.has(key)).toBe(true);
      expect(bugFieldIds.has(key)).toBe(true);
    }
    const bugAreaField = bugTemplate.body?.find((item) => item.id === "area");
    expect(bugAreaField?.attributes?.options).toEqual(ALL_FEEDBACK_AREAS);

    const featureTemplate = (await parseYaml(
      await readIssueTemplateFile("feature_request.yml"),
    )) as ParsedIssueTemplate;
    expect(featureTemplate.labels).toContain("enhancement");

    const featureFieldIds = new Set(
      (featureTemplate.body ?? []).map((item) => item.id).filter(Boolean),
    );
    const featureUrl = new URL(
      buildFeatureRequestUrl({
        appVersion: "0.1.0",
        platform: "macos",
        activeNav: "docs",
      }),
    );
    for (const key of ["area", "app_version"]) {
      expect(featureUrl.searchParams.has(key)).toBe(true);
      expect(featureFieldIds.has(key)).toBe(true);
    }
    const featureAreaField = featureTemplate.body?.find(
      (item) => item.id === "area",
    );
    expect(featureAreaField?.attributes?.options).toEqual(ALL_FEEDBACK_AREAS);
  });
});
