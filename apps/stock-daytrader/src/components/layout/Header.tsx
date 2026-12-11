import type { ReactNode } from "react";
import type { Mode } from "../../types";
import { Icon } from "./Icons";
import { ModeTabs } from "./ModeTabs";
import { pages, type Page } from "./navigation";

interface Props {
  page: Page;
  mode: Mode;
  /** 미장·비트코인은 실전만 있어 조회 모드 탭을 숨긴다 */
  showModes: boolean;
  /** 모드 탭 자리에 둘 탭(비트코인 엔진 전환) */
  tabs?: ReactNode;
  onMode: (mode: Mode) => void;
  onSettings: () => void;
  status: { label: string; active: boolean };
  /** 예: "09:31 ET · 23:31 KST" */
  clock: string;
  example: boolean;
  actions?: ReactNode;
}

export function Header({ page, mode, showModes, tabs, onMode, onSettings, status, clock, example, actions }: Props) {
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
        {showModes && <ModeTabs mode={mode} onMode={onMode} />}
        {tabs}
        {actions && <div className="header-actions">{actions}</div>}
        {page !== "dashboard" && <p className="header-status"><span className={`status-dot ${status.active ? "status-ok" : ""}`} />{status.label}</p>}
      </div>
      <button type="button" className="icon-button header-settings" aria-label="설정" onClick={onSettings}><Icon name="settings" /></button>
      <p className="header-meta">
        {example && <span className="example-label">예시 데이터</span>}
        <span>{mode === "Paper" ? "DEMO" : "LIVE"} · <time>{clock}</time></span>
      </p>
    </header>
  );
}
