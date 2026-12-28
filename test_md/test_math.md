# LaTeX Math Rendering Test

Switch to **Rendered** view (`Ctrl+Shift+V` / View → Rendered) to verify native math typesetting.

## Display Math (reported issue)

$$\mathbf{d}(u,v) = (d_x, d_y, d_z)^T = R_{bc} \cdot \begin{bmatrix} (u - c_x) / f_x \\ (v - c_y) / f_y \\ 1 \end{bmatrix}$$

## Inline Math in Prose

Camera intrinsics $K = \begin{bmatrix} f_x & 0 & c_x \\ 0 & f_y & c_y \\ 0 & 0 & 1 \end{bmatrix}$ map normalized image coordinates $\hat{\mathbf{x}} = (u - c_x)/f_x$ with depth $z$, combined with **bold**, *italic*, and `code` spans.

## Fractions, Roots, and Scripts

$$\frac{1}{\sqrt{2\pi\sigma^2}} \exp\left(-\frac{(x-\mu)^2}{2\sigma^2}\right) \qquad \sum_{i=1}^{n} x_i^2 \qquad \prod_{k=1}^{m} \frac{1}{k!} \qquad \int_{0}^{2\pi} \sin^2\theta \, d\theta = \pi$$

## Greek Letters and Operators

$$\alpha + \beta \leq \Gamma(\delta) \implies \nabla \times \mathbf{E} = -\frac{\partial \mathbf{B}}{\partial t}, \quad \|\mathbf{x}\|_2 = \sqrt{\sum_{j} x_j^2} \approx \infty$$

## Matrices and Cases

$$R_{bc} = \begin{pmatrix} \cos\theta & -\sin\theta \\ \sin\theta & \cos\theta \end{pmatrix}, \qquad f(x) = \begin{cases} x^2, & x \ge 0 \\ -x, & x < 0 \end{cases}$$

## Delimiters, Accents, and Text

$$\hat{\mathbf{d}} = \frac{\mathbf{d}}{\|\mathbf{d}\|}, \quad \bar{x} = \frac{1}{N}\sum_{i=1}^N x_i, \quad \sqrt[3]{x+y}, \quad \langle a, b \rangle, \quad \text{when } x \neq 0$$

## Math Code Fence

```math
\det(A - \lambda I) = 0 \iff \lambda \in \sigma(A)
```

## Markdown Interactions

- List item with formula $\lambda = \frac{h}{p}$ inside a bullet.
- Formula with `$` nearby in currency: price is $100 and $200, not math.
- Escaped dollar \$x is literal text, while $x$ is math.

## Malformed Formula Graceful Fallback

Inline broken formula: $\frac{1}{2 + \unknowncmd{3}}$ — surrounding text should still render.
