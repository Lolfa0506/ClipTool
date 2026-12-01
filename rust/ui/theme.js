// The theme of the last start, before the first picture is drawn. (app.js then takes it from the settings.)
try {
  const theme = localStorage.getItem("theme");
  if (theme) document.documentElement.dataset.theme = theme;
} catch {}
