import { InnateProvider } from "innate-ui";

import { AppRouter } from "@/router";

export default function App() {
  return (
    <InnateProvider>
      <AppRouter />
    </InnateProvider>
  );
}
