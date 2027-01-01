// Bundles what signs a person's strokes, for the app to serve beside its page: in
// one file, with what the signer else loads later, as the app serves only that.

export default {
  input: "@oleaph/signer",
  output: { file: "app/page/signer.js", minify: true, codeSplitting: false },
};
