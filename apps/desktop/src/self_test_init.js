// Self-test only (injected at document start): collect CSP violations from
// the very first byte of the page so the test can assert there were none.
(function () {
  var seen = [];
  Object.defineProperty(window, '__MK_SELFTEST_CSP', { value: seen });
  document.addEventListener(
    'securitypolicyviolation',
    function (e) {
      seen.push({
        directive: e.effectiveDirective || e.violatedDirective,
        blocked: String(e.blockedURI || ''),
        source: String(e.sourceFile || ''),
        line: e.lineNumber || 0,
        sample: String(e.sample || ''),
      });
    },
    true
  );
})();
