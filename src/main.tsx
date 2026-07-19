import React from "react";
import ReactDOM from "react-dom/client";
import App from "./App";
import WebApp from "./WebApp";
import "./styles.css";

const Root = "__TAURI_INTERNALS__" in window ? App : WebApp;

ReactDOM.createRoot(document.getElementById("root")!).render(
  <React.StrictMode>
    <Root />
  </React.StrictMode>,
);
