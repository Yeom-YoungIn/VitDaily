export const pages = [
  { id: "dashboard", label: "대시보드", title: "자동 트레이딩", description: "" },
  { id: "trades", label: "거래 내역", title: "거래 내역", description: "자동 트레이딩으로 실행된 주문과 체결 내역을 확인해요." },
  { id: "holdings", label: "보유 종목", title: "보유 종목", description: "보유 중인 종목과 계좌의 자산 구성을 확인해요." },
  { id: "accuracy", label: "판단 적중률", title: "판단 적중률", description: "AI 장세 판단이 실제 장세와 얼마나 맞았는지 확인해요." },
  { id: "retro", label: "일일 회고", title: "일일 회고", description: "하루의 판단·종목·전략·주문을 되짚고 다음 거래에 고칠 점을 봐요." },
  { id: "systemLog", label: "시스템 로그", title: "시스템 로그", description: "자동 트레이딩의 상태와 주요 이벤트를 확인해요." },
] as const;

export type Page = (typeof pages)[number]["id"];
