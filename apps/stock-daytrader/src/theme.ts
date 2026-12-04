import { useEffect, useState } from "react";
import { getCurrentWindow } from "@tauri-apps/api/window";
import { isMock } from "./api";

export type ThemePref = "light" | "dark" | "system";

const storageKey = "autotrade.theme";
const changeEvent = "autotrade-themechange";
const systemDark = window.matchMedia("(prefers-color-scheme: dark)");
let current: ThemePref = "system";

export function loadTheme(): ThemePref {
  try {
    const v = localStorage.getItem(storageKey);
    return v === "light" || v === "dark" ? v : "system";
  } catch {
    return "system";
  }
}

/** 시스템이어도 실제 테마를 data-theme에 넣는다. CSS는 이 속성만 보고 다크 색을 고른다. */
function paint() {
  document.documentElement.dataset.theme = current === "system" ? (systemDark.matches ? "dark" : "light") : current;
  window.dispatchEvent(new Event(changeEvent));
}

systemDark.addEventListener("change", () => { if (current === "system") paint(); });

export function applyTheme(pref: ThemePref) {
  current = pref;
  paint();
  // 웹 화면만 바꾸면 네이티브 제목 표시줄은 OS 외관을 따른다. null이면 다시 OS를 따른다.
  if (!isMock) getCurrentWindow().setTheme(pref === "system" ? null : pref).catch((e) => console.error("창 테마 적용 실패", e));
}

export function saveTheme(pref: ThemePref) {
  try { localStorage.setItem(storageKey, pref); } catch { /* 저장소 접근이 막혀도 이번 실행에는 적용한다. */ }
  applyTheme(pref);
}

/** 실제 색이 바뀔 때마다 값이 바뀐다. CSS 변수를 직접 읽는 캔버스 차트가 다시 칠할 때 쓴다. */
export function useThemeVersion() {
  const [version, setVersion] = useState(0);
  useEffect(() => {
    const bump = () => setVersion((v) => v + 1);
    window.addEventListener(changeEvent, bump);
    return () => window.removeEventListener(changeEvent, bump);
  }, []);
  return version;
}
