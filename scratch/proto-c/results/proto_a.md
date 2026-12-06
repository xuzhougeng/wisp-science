# Prototype C — prototype A's SYNTHETIC 52-cell session

Tokens: mode flags, method names, inline scripts; n=1+2; IDF from the calibration corpus store (240 recipes). Thresholds used: wJ ≥ 0.225, wC ≥ 0.45; stored recipes with < 4 distinct tokens are excluded. Note: the session calls prototype A's stand-in methods (`row_sum`, `col_sums`, `row_mean`, `to_array`), which real pandas code in the corpus never calls, so its similarity to the corpus family is not a recall measurement.

## Recipes

| view | cells | distinct tokens | tokens |
|---|---|---|---|
| whole session (52 cells) | 52 | 29 | pandas.read_csv → ?.head → ?.dropna → ?.startswith → ?.row_sum → ?.col_sums → ?.copy → ?.head → ?.log2p → ?.setdefault → ?.append → ?.row_mean → ?.to_array → ?.mean → numpy.linalg.svd → ?.sum → matplotlib.pyplot.figure → matplotlib.pyplot.scatter → matplotlib.pyplot.savefig → numpy.apply_along_axis → numpy.linalg.svd → ?.sum → numpy.random.seed → numpy.random.permutation → ?.row_mean → ?.append → numpy.array → numpy.abs → ?.mean → numpy.abs → ?.sum → numpy.abs → ?.sum → ?.report → ?.sort_values → ?.head → ?.copy → matplotlib.pyplot.figure → numpy.log10 → matplotlib.pyplot.scatter → numpy.log10 → matplotlib.pyplot.axhline → matplotlib.pyplot.title → matplotlib.pyplot.savefig → ?.to_csv → ?.report |
| whole session, failed cells dropped | 50 | 29 | pandas.read_csv → ?.head → ?.dropna → ?.startswith → ?.row_sum → ?.col_sums → ?.copy → ?.head → ?.log2p → ?.setdefault → ?.append → ?.row_mean → ?.to_array → ?.mean → numpy.linalg.svd → ?.sum → matplotlib.pyplot.figure → matplotlib.pyplot.scatter → matplotlib.pyplot.savefig → numpy.apply_along_axis → numpy.linalg.svd → ?.sum → numpy.random.seed → numpy.random.permutation → ?.row_mean → ?.append → numpy.array → numpy.abs → ?.mean → numpy.abs → ?.sum → numpy.abs → ?.sum → ?.report → ?.sort_values → ?.head → ?.copy → matplotlib.pyplot.figure → numpy.log10 → matplotlib.pyplot.scatter → numpy.log10 → matplotlib.pyplot.axhline → matplotlib.pyplot.title → matplotlib.pyplot.savefig → ?.to_csv → ?.report |
| T1_key_number observed slice (M3 lite) | 25 | 16 | pandas.read_csv → ?.dropna → ?.startswith → ?.row_sum → ?.col_sums → ?.copy → ?.log2p → ?.setdefault → ?.append → ?.row_mean → numpy.random.seed → numpy.random.permutation → ?.row_mean → ?.append → numpy.array → numpy.abs → ?.mean → numpy.abs → ?.sum |
| T1_key_number LOO-necessary | 22 | 15 | pandas.read_csv → ?.startswith → ?.row_sum → ?.col_sums → ?.copy → ?.log2p → ?.setdefault → ?.append → ?.row_mean → numpy.random.seed → numpy.random.permutation → ?.row_mean → ?.append → numpy.array → numpy.abs → ?.mean → numpy.abs → ?.sum |
| T1_key_number session up to target | 38 | 23 | pandas.read_csv → ?.head → ?.dropna → ?.startswith → ?.row_sum → ?.col_sums → ?.copy → ?.head → ?.log2p → ?.setdefault → ?.append → ?.row_mean → ?.to_array → ?.mean → numpy.linalg.svd → ?.sum → matplotlib.pyplot.figure → matplotlib.pyplot.scatter → matplotlib.pyplot.savefig → numpy.apply_along_axis → numpy.linalg.svd → ?.sum → numpy.random.seed → numpy.random.permutation → ?.row_mean → ?.append → numpy.array → numpy.abs → ?.mean → numpy.abs → ?.sum → numpy.abs → ?.sum |
| T2_volcano_svg observed slice (M3 lite) | 29 | 22 | pandas.read_csv → ?.dropna → ?.startswith → ?.row_sum → ?.col_sums → ?.copy → ?.log2p → ?.setdefault → ?.append → ?.row_mean → numpy.random.seed → numpy.random.permutation → ?.row_mean → ?.append → numpy.array → numpy.abs → ?.mean → numpy.abs → ?.sum → matplotlib.pyplot.figure → numpy.log10 → matplotlib.pyplot.scatter → numpy.log10 → matplotlib.pyplot.axhline → matplotlib.pyplot.title → matplotlib.pyplot.savefig |
| T2_volcano_svg LOO-necessary | 26 | 21 | pandas.read_csv → ?.startswith → ?.row_sum → ?.col_sums → ?.copy → ?.log2p → ?.setdefault → ?.append → ?.row_mean → numpy.random.seed → numpy.random.permutation → ?.row_mean → ?.append → numpy.array → numpy.abs → ?.mean → numpy.abs → ?.sum → matplotlib.pyplot.figure → numpy.log10 → matplotlib.pyplot.scatter → numpy.log10 → matplotlib.pyplot.axhline → matplotlib.pyplot.title → matplotlib.pyplot.savefig |
| T2_volcano_svg session up to target | 48 | 28 | pandas.read_csv → ?.head → ?.dropna → ?.startswith → ?.row_sum → ?.col_sums → ?.copy → ?.head → ?.log2p → ?.setdefault → ?.append → ?.row_mean → ?.to_array → ?.mean → numpy.linalg.svd → ?.sum → matplotlib.pyplot.figure → matplotlib.pyplot.scatter → matplotlib.pyplot.savefig → numpy.apply_along_axis → numpy.linalg.svd → ?.sum → numpy.random.seed → numpy.random.permutation → ?.row_mean → ?.append → numpy.array → numpy.abs → ?.mean → numpy.abs → ?.sum → numpy.abs → ?.sum → ?.report → ?.sort_values → ?.head → ?.copy → matplotlib.pyplot.figure → numpy.log10 → matplotlib.pyplot.scatter → numpy.log10 → matplotlib.pyplot.axhline → matplotlib.pyplot.title → matplotlib.pyplot.savefig |
| T3_pca_svg observed slice (M3 lite) | 18 | 16 | pandas.read_csv → ?.dropna → ?.startswith → ?.row_sum → ?.col_sums → ?.copy → ?.log2p → ?.setdefault → ?.append → ?.row_mean → ?.to_array → ?.mean → numpy.linalg.svd → matplotlib.pyplot.figure → matplotlib.pyplot.scatter → matplotlib.pyplot.savefig |
| T3_pca_svg LOO-necessary | 13 | 12 | pandas.read_csv → ?.startswith → ?.row_sum → ?.col_sums → ?.copy → ?.log2p → ?.to_array → ?.mean → numpy.linalg.svd → matplotlib.pyplot.figure → matplotlib.pyplot.scatter → matplotlib.pyplot.savefig |
| T3_pca_svg session up to target | 25 | 18 | pandas.read_csv → ?.head → ?.dropna → ?.startswith → ?.row_sum → ?.col_sums → ?.copy → ?.head → ?.log2p → ?.setdefault → ?.append → ?.row_mean → ?.to_array → ?.mean → numpy.linalg.svd → ?.sum → matplotlib.pyplot.figure → matplotlib.pyplot.scatter → matplotlib.pyplot.savefig |

## Nearest stored recipes (calibration corpus)

| view | best wJ (family) | best wC (family) | families with wJ ≥ θ | families with wC ≥ θ |
|---|---|---|---|---|
| whole session (52 cells) | 0.14 (bulk_de_pandas_py) | 0.52 (bulk_de_pandas_py) | — | bulk_de_pandas_py |
| whole session, failed cells dropped | 0.14 (bulk_de_pandas_py) | 0.52 (bulk_de_pandas_py) | — | bulk_de_pandas_py |
| T1_key_number observed slice (M3 lite) | 0.11 (bulk_de_pandas_py) | 0.25 (bulk_de_pandas_py) | — | — |
| T1_key_number LOO-necessary | 0.11 (bulk_de_pandas_py) | 0.25 (bulk_de_pandas_py) | — | — |
| T1_key_number session up to target | 0.11 (bulk_de_pandas_py) | 0.33 (bulk_de_pandas_py) | — | — |
| T2_volcano_svg observed slice (M3 lite) | 0.20 (bulk_de_pandas_py) | 0.50 (bulk_de_pandas_py) | — | bulk_de_pandas_py |
| T2_volcano_svg LOO-necessary | 0.20 (bulk_de_pandas_py) | 0.50 (bulk_de_pandas_py) | — | bulk_de_pandas_py |
| T2_volcano_svg session up to target | 0.14 (bulk_de_pandas_py) | 0.50 (bulk_de_pandas_py) | — | bulk_de_pandas_py |
| T3_pca_svg observed slice (M3 lite) | 0.06 (bulk_de_pandas_py) | 0.17 (plot_heatmap_py) | — | — |
| T3_pca_svg LOO-necessary | 0.07 (bulk_de_pandas_py) | 0.16 (bulk_de_pandas_py) | — | — |
| T3_pca_svg session up to target | 0.07 (bulk_de_pandas_py) | 0.20 (bulk_de_pandas_py) | — | — |

## Similarity between the three Findings of the same session

| pair | slices wJ | slices wC | whole-session-up-to-target wJ |
|---|---|---|---|
| T1_key_number vs T2_volcano_svg | 0.77 | 1.00 | 0.78 |
| T1_key_number vs T3_pca_svg | 0.42 | 0.63 | 0.65 |
| T2_volcano_svg vs T3_pca_svg | 0.39 | 0.69 | 0.51 |
