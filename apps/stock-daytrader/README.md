# Stock Daytrader

## 비정상 종료 시 자동 재시작 (launchd)

`cp launchd/kr.stock-daytrader.plist ~/Library/LaunchAgents/ && launchctl bootstrap gui/$UID ~/Library/LaunchAgents/kr.stock-daytrader.plist`
앱을 `/Applications/Stock Daytrader.app`에 설치한 뒤 실행한다. 해제는 `launchctl bootout gui/$UID/kr.stock-daytrader`.
