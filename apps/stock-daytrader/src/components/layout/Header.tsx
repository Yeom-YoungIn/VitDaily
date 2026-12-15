import type { ReactNode } from "react";
import type { Mode } from "../../types";
import { Icon } from "./Icons";
import { ModeTabs } from "./ModeTabs";
import { pages, type Page } from "./navigation";

interface Props {
  page: Page;
  mode: Mode;
  /** 모드 탭 자리에 둘 탭(비트코인 엔진 전환) */
  tabs?: ReactNode;
  onMode: (mode: Mode) => void;
  onSettings: () => void;
  onRefresh: () => void;
  status: { label: string; active: boolean };
  /** 예: "09:31 ET · 23:31 KST" */
  clock: string;
  example: boolean;
  actions?: ReactNode;
}

export function Header({ page, mode, tabs, onMode, onSettings, onRefresh, status, clock, example, actions }: Props) {
  const current = pages.find(({ id }) => id === page) ?? pages[0];
  return (
    <header className="page-header">
      <div className="page-intro">
        <p className="page-context">나의 투자</p>
        <h1>{current.title}</h1>
        {(current.description || page === "dashboard") && <p className="page-description">
          {page === "dashboard" && <span className={`status-dot ${status.active ? "status-ok" : ""}`} />}
          {current.description || status.label}
        </p>}
      </div>
      <div className="header-controls">
        <ModeTabs mode={mode} onMode={onMode} />
        {tabs}
        {actions && <div className="header-actions">{actions}</div>}
        {page !== "dashboard" && <p className="header-status"><span className={`status-dot ${status.active ? "status-ok" : ""}`} />{status.label}</p>}
      </div>
      <div className="header-buttons">
        <button type="button" className="icon-button" aria-label="새로고침" title="새로고침 (⌘R)" onClick={onRefresh}><Icon name="refresh" /></button>
        <button type="button" className="icon-button" aria-label="설정" onClick={onSettings}><Icon name="settings" /></button>
      </div>
      <p className="header-meta">
        {example && <span className="example-label">예시 데이터</span>}
        <span>{mode === "Paper" ? "DEMO" : "LIVE"} · <time>{clock}</time></span>
      </p>
    </header>
  );
}
