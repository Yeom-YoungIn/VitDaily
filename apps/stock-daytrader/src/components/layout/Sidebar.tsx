import { Icon } from "./Icons";
import { pages, type Page } from "./navigation";

interface Props { page: Page; onPage: (page: Page) => void }

export function Navigation({ page, onPage }: Props) {
  return (
    <nav className="main-nav" aria-label="메뉴">
      {pages.map(({ id, label }) => (
        <button key={id} type="button" aria-current={page === id ? "page" : undefined} onClick={() => onPage(id)}>
          <Icon name={id} /><span>{label}</span>
        </button>
      ))}
    </nav>
  );
}

export function Sidebar({ systemOk, ...navigation }: Props & { systemOk: boolean | null }) {
  return (
    <aside className="sidebar">
      <div className="brand"><span className="brand-mark"><Icon name="logo" /></span>AutoTrade</div>
      <Navigation {...navigation} />
      <p className="sidebar-status"><span className={`status-dot ${systemOk === true ? "status-ok" : systemOk === false ? "status-error" : ""}`} />
        {systemOk === true ? "시스템 정상" : systemOk === false ? "시스템 확인 필요" : "시스템 상태 확인 중"}
      </p>
    </aside>
  );
}
