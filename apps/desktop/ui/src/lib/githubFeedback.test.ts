import { beforeEach, describe, expect, it, vi } from "vitest";

const mocks = vi.hoisted(() => ({
  openExternalUrl: vi.fn(),
}));

vi.mock("./workspaceClient", () => ({
  openExternalUrl: mocks.openExternalUrl,
}));

import {
  GITHUB_ISSUES_NEW_URL,
  buildBugReportUrl,
  buildFeatureRequestUrl,
  formatAppVersion,
  openBugReport,
  openFeatureRequest,
  resolveFeedbackArea,
} from "./githubFeedback";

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

  it("normalizes app version prefix without double-prefixing", () => {
    expect(formatAppVersion("0.1.0")).toBe("v0.1.0");
    expect(formatAppVersion("v0.1.0")).toBe("v0.1.0");
    expect(formatAppVersion("  1.2.3  ")).toBe("v1.2.3");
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
});
