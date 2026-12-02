import { Navigation } from "./Sidebar";
import type { Page } from "./navigation";

export function MobileHeader({ page, onPage }: { page: Page; onPage: (page: Page) => void }) {
  return <div className="mobile-nav"><Navigation page={page} onPage={onPage} /></div>;
}
