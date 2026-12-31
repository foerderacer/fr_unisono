import { GITHUB_REPO_URL, openExternalUrl } from "./workspaceClient";

export { GITHUB_REPO_URL };
export const GITHUB_ISSUES_NEW_URL = `${GITHUB_REPO_URL}/issues/new`;

export type FeedbackArea =
  | "Files"
  | "Docs"
  | "Finance"
  | "3D Printing"
  | "Chat"
  | "Automations"
  | "MCP / AI"
  | "Settings"
  | "Other";

export interface FeedbackContext {
  appVersion: string;
  platform: string;
  activeNav?: string;
}

const NAV_TO_FEEDBACK_AREA: Record<string, FeedbackArea> = {
  files: "Files",
  docs: "Docs",
  finance: "Finance",
  slicer: "3D Printing",
  talk: "Chat",
  automation: "Automations",
  mcp: "MCP / AI",
  settings: "Settings",
};

export function resolveFeedbackArea(activeNav?: string): FeedbackArea {
  if (!activeNav) return "Other";
  return NAV_TO_FEEDBACK_AREA[activeNav] ?? "Other";
}

export function formatAppVersion(version: string): string {
  const trimmed = version.trim();
  if (!trimmed) return "";
  const normalized = trimmed.replace(/^v+/i, "");
  return normalized ? `v${normalized}` : "";
}

export function buildBugReportUrl(context: FeedbackContext): string {
  const params = new URLSearchParams({
    template: "bug_report.yml",
    labels: "bug",
    area: resolveFeedbackArea(context.activeNav),
  });
  const version = formatAppVersion(context.appVersion);
  if (version) {
    params.set("app_version", version);
  }
  const platform = context.platform.trim();
  if (platform) {
    params.set("platform", platform);
  }
  return `${GITHUB_ISSUES_NEW_URL}?${params.toString()}`;
}

export function buildFeatureRequestUrl(context: FeedbackContext): string {
  const params = new URLSearchParams({
    template: "feature_request.yml",
    labels: "enhancement",
    area: resolveFeedbackArea(context.activeNav),
  });
  const version = formatAppVersion(context.appVersion);
  if (version) {
    params.set("app_version", version);
  }
  return `${GITHUB_ISSUES_NEW_URL}?${params.toString()}`;
}

export async function openBugReport(context: FeedbackContext): Promise<void> {
  await openExternalUrl(buildBugReportUrl(context));
}

export async function openFeatureRequest(
  context: FeedbackContext,
): Promise<void> {
  await openExternalUrl(buildFeatureRequestUrl(context));
}
