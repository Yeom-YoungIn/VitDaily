import { useEffect, useState } from "react";

export type ThemePref = "light" | "dark" | "system";

const storageKey = "autotrade.theme";
const changeEvent = "autotrade-themechange";

export function loadTheme(): ThemePref {
  try {
    const v = localStorage.getItem(storageKey);
    return v === "light" || v === "dark" ? v : "system";
  } catch {
    return "system";
  }
}

/** 시스템이면 속성을 지워 CSS의 prefers-color-scheme가 정하게 한다. */
export function applyTheme(pref: ThemePref) {
  if (pref === "system") delete document.documentElement.dataset.theme;
  else document.documentElement.dataset.theme = pref;
  window.dispatchEvent(new Event(changeEvent));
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
    // 라이트·다크를 직접 고른 상태면 OS 외관이 바뀌어도 색이 그대로다.
    const bumpIfSystem = () => { if (!document.documentElement.dataset.theme) bump(); };
    const media = window.matchMedia("(prefers-color-scheme: dark)");
    window.addEventListener(changeEvent, bump);
    media.addEventListener("change", bumpIfSystem);
    return () => {
      window.removeEventListener(changeEvent, bump);
      media.removeEventListener("change", bumpIfSystem);
    };
  }, []);
  return version;
}
