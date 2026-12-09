# A pasted picture, live: pre-registration (2026-12-06, before the first call)

Question: does the real Messages API take a message from the person that carries a pasted picture,
in the shape the adapter builds (the picture first, then the words)?
Metric: whether the call comes back with a text reply. 2 calls, the same request twice.
Pass: 2 of 2 come back with text. Failure: an HTTP error on either.
Prediction: pass, and the reply names something of the picture (the app's own 128x128 icon).
Model: claude-haiku-5-5. Cost: a few hundred tokens a call.
Not measured by this: the page's paste handling in the real app window (covered by a page test with
a stubbed engine), other providers.

## Result (measured, branch feat/paste-a-picture)
2 of 2 calls came back with text: 'An orange, stylized goat head logo on white.' and 'A stylized orange goat head with curved horns.' (input 49 tokens each, output 17 and 65). Pass. The prediction held.
