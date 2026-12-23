// A 3D model on a file's page (FilePreview.tsx): STL, OBJ, glTF and GLB, drawn with three.js,
// turned with the pointer and zoomed with the wheel or a pinch. Loaded on its own (`chunk`): never
// in the main bundle.
import { useEffect, useRef, useState } from "react";
import { Trans, useTranslation } from "react-i18next";
import { Box } from "lucide-react";
import {
  AmbientLight,
  Box3,
  BufferGeometry,
  DirectionalLight,
  DoubleSide,
  EdgesGeometry,
  HemisphereLight,
  LineBasicMaterial,
  LineSegments,
  LoadingManager,
  Material,
  Mesh,
  MeshStandardMaterial,
  Object3D,
  PerspectiveCamera,
  Scene,
  Texture,
  Vector3,
  WebGLRenderer,
} from "three";
import { OrbitControls } from "three/addons/controls/OrbitControls.js";
import { GLTFLoader } from "three/addons/loaders/GLTFLoader.js";
import { OBJLoader } from "three/addons/loaders/OBJLoader.js";
import { STLLoader } from "three/addons/loaders/STLLoader.js";
import { usePref } from "../shell/theme";
import type { S } from "../api/client";
import { Empty } from "./ui";

/** Where two faces meet at more than this (degrees), an edge is drawn: a box's corners, a rim,
 *  a hole, not the facets of a curved surface. */
const EDGE_ANGLE = 30;

/**
 * The model in `data`, the file at `url` (its raw address at a commit, `root` that commit's),
 * filling its box. A model without colors of its own (STL, OBJ: their MTL is not read) takes
 * `--model`, the theme's. Its shape shows by its shading (lit from above and from where it is
 * looked at, little light from everywhere) and by its edges, in `--model-edge`, which can be
 * hidden (kept per browser).
 */
export function ModelView({ data, url, root, format, name }: { data: ArrayBuffer; url: string; root: string; format: S["ModelFormat"]; name: string }) {
  const { t } = useTranslation("code");
  const box = useRef<HTMLDivElement>(null);
  const [failed, setFailed] = useState<"no_webgl" | "unreadable" | null>(null);
  const [edges, setEdges] = usePref("model.edges", true);
  // the toggle, as the scene reads it at each drawing, and how to draw again from here
  const edgesShown = useRef(edges);
  edgesShown.current = edges;
  const redraw = useRef<(() => void) | null>(null);
  useEffect(() => {
    const el = box.current!;
    let renderer: WebGLRenderer;
    try {
      renderer = new WebGLRenderer({ antialias: true, alpha: true });
    } catch {
      setFailed("no_webgl");
      return;
    }
    renderer.setPixelRatio(Math.min(devicePixelRatio, 2));
    renderer.domElement.setAttribute("role", "img");
    el.append(renderer.domElement);
    const scene = new Scene();
    const camera = new PerspectiveCamera(40, 1, 0.1, 1000);
    // lit from where it is looked at (a little above and to the side, so faces turned differently
    // differ), brighter from above than from below, and little from everywhere: faces at other
    // angles take other shades
    const key = new DirectionalLight("white", 2.4);
    key.position.set(0.6, 0.8, 1);
    camera.add(key);
    scene.add(camera, new HemisphereLight("white", "dimgray", 1.1), new AmbientLight("white", 0.15));
    const controls = new OrbitControls(camera, renderer.domElement);
    // both sides of each face: STL and OBJ files often have faces the wrong way round (a mirrored
    // export), whose fronts would face inward and leave the model seen from the inside
    const ours = new MeshStandardMaterial({ roughness: 0.45, metalness: 0, side: DoubleSide });
    const line = new LineBasicMaterial();
    let model: Object3D | null = null;
    // worked out the first time they are shown (a big model's take a moment), then kept
    let lines: Object3D[] | null = null;
    let alive = true;
    const render = () => {
      if (model && edgesShown.current) lines ??= outline(model, line);
      for (const l of lines ?? []) l.visible = edgesShown.current;
      renderer.render(scene, camera);
    };
    // the theme's colors: read when it changes, not at each drawing while the model turns
    const theme = () => {
      const css = getComputedStyle(el);
      ours.color.set(css.getPropertyValue("--model").trim() || "grey");
      line.color.set(css.getPropertyValue("--model-edge").trim() || "black");
      render();
    };
    theme();
    redraw.current = render;
    controls.addEventListener("change", render);
    const resize = () => {
      const { width, height } = el.getBoundingClientRect();
      if (!width || !height) return;
      renderer.setSize(width, height);
      camera.aspect = width / height;
      camera.updateProjectionMatrix();
      render();
    };
    const sized = new ResizeObserver(resize);
    sized.observe(el);
    // a theme picked here or by the system: the model takes its color
    const themed = new MutationObserver(theme);
    themed.observe(document.documentElement, { attributes: true, attributeFilter: ["data-theme"] });
    const scheme = matchMedia("(prefers-color-scheme: dark)");
    scheme.addEventListener("change", theme);

    parse(data, url, root, format, ours).then(
      (m) => {
        if (!alive) return dispose(m);
        model = m;
        scene.add(m);
        frame(m, camera, controls);
        resize();
      },
      () => alive && setFailed("unreadable"),
    );
    return () => {
      alive = false;
      sized.disconnect();
      themed.disconnect();
      scheme.removeEventListener("change", theme);
      controls.dispose();
      if (model) dispose(model);
      redraw.current = null;
      ours.dispose();
      line.dispose();
      renderer.dispose();
      // its GPU context now, not at the next garbage collection: a browser keeps few of them
      renderer.forceContextLoss();
      renderer.domElement.remove();
    };
  }, [data, url, root, format, name]);
  useEffect(() => {
    redraw.current?.();
  }, [edges]);
  // what the canvas is, on the one just made above, and again as the language changes
  useEffect(() => {
    box.current?.querySelector("canvas")?.setAttribute("aria-label", t("model.label", { name }));
  }, [data, url, root, format, name, t]);
  if (failed)
    return (
      <Empty>
        <Trans t={t} i18nKey={`model.${failed}`} components={{ a: <a href={url} /> }} />
      </Empty>
    );
  return (
    <div className="model-view">
      <div ref={box} className="model-canvas" />
      <div className="row model-foot">
        <p className="small muted">
          {/* by what there is to point with: a mouse or a finger */}
          <span className="model-hint-mouse">{t("model.hint_mouse")}</span>
          <span className="model-hint-touch">{t("model.hint_touch")}</span>
        </p>
        <button type="button" className={`icon-btn ${edges ? "on" : ""}`} onClick={() => setEdges(!edges)} aria-pressed={edges} title={t("model.edges")} aria-label={t("model.edges")}>
          <Box size={16} />
        </button>
      </div>
    </div>
  );
}

async function parse(data: ArrayBuffer, url: string, root: string, format: S["ModelFormat"], ours: Material): Promise<Object3D> {
  if (format === "stl") {
    const geometry = new STLLoader().parse(data);
    // from the triangles, not the file: many tools write `0 0 0` for every facet's normal, which
    // leaves the model unlit (one flat shade, its shape lost)
    geometry.computeVertexNormals();
    const mesh = new Mesh(geometry, ours);
    // STL comes from CAD tools, up is Z there; Y here
    mesh.rotation.x = -Math.PI / 2;
    return mesh;
  }
  if (format === "obj") {
    const group = new OBJLoader().parse(new TextDecoder().decode(data));
    group.traverse((o) => {
      if (o instanceof Mesh) o.material = ours;
    });
    return group;
  }
  const scene = (await gltf(data, url, root)).scene;
  // a glTF mesh may come without normals (the format leaves them to the viewer): as STL's
  scene.traverse((o) => {
    if (o instanceof Mesh && !o.geometry.getAttribute("normal")) o.geometry.computeVertexNormals();
  });
  return scene;
}

/**
 * A glTF scene: its own files (`"uri"`: buffers, textures) are read beside it, under `root` (its
 * commit's raw address), never elsewhere: not another site (the viewer's address), not the rest
 * of this one (the API, with the viewer's cookies). What the file holds itself (`data:`) or makes
 * (`blob:`) the page's CSP lets it fetch (`connect-src`, web.rs).
 */
function gltf(data: ArrayBuffer, url: string, root: string) {
  const dir = new URL(".", new URL(url, location.href)).href;
  // the commit's files: `<project>/-/raw/<commit>/`
  const files = new URL(`${root}/`, location.href).href;
  const manager = new LoadingManager();
  manager.setURLModifier((u) => {
    if (/^(data|blob):/.test(u)) return u;
    const abs = new URL(u, dir).href;
    // out of the commit's files (another site, `../` past them): a path the server serves no
    // file at (storage refuses one starting with `-`), and the model loads without it or fails
    return abs.startsWith(files) ? abs : `${files}-`;
  });
  return new GLTFLoader(manager).parseAsync(data, dir);
}

/** Lines where the model's faces meet at more than `EDGE_ANGLE`, a set per mesh (it moves with
 *  it), drawn over the faces they edge; meshes sharing a geometry (a glTF's) share its lines. */
function outline(model: Object3D, material: LineBasicMaterial): Object3D[] {
  const meshes: Mesh[] = [];
  model.traverse((o) => o instanceof Mesh && meshes.push(o));
  const edged = new Map<BufferGeometry, EdgesGeometry>();
  return meshes.map((mesh) => {
    // the faces a little behind their own edges, so the lines are not half hidden by them
    for (const m of [mesh.material].flat() as Material[]) {
      m.polygonOffset = true;
      m.polygonOffsetFactor = 1;
      m.polygonOffsetUnits = 1;
    }
    let geometry = edged.get(mesh.geometry);
    if (!geometry) edged.set(mesh.geometry, (geometry = new EdgesGeometry(mesh.geometry, EDGE_ANGLE)));
    const lines = new LineSegments(geometry, material);
    mesh.add(lines);
    return lines;
  });
}

/** The camera looking at the whole model from above and in front, which turns about its middle. */
function frame(model: Object3D, camera: PerspectiveCamera, controls: OrbitControls) {
  const bounds = new Box3().setFromObject(model);
  const size = bounds.getSize(new Vector3()).length() || 1;
  const middle = bounds.getCenter(new Vector3());
  // the whole of it in view whichever way it is turned: its bounding sphere fits the view
  const distance = size / (2 * Math.tan((camera.fov * Math.PI) / 360));
  camera.near = size / 100;
  camera.far = size * 100;
  camera.position.copy(middle).add(new Vector3(0.6, 0.5, 1).normalize().multiplyScalar(distance));
  camera.updateProjectionMatrix();
  controls.target.copy(middle);
  controls.minDistance = size / 20;
  controls.maxDistance = size * 10;
  controls.update();
}

function dispose(model: Object3D) {
  model.traverse((o) => {
    if (o instanceof LineSegments) return void (o.geometry as BufferGeometry).dispose();
    if (!(o instanceof Mesh)) return;
    (o.geometry as BufferGeometry).dispose();
    for (const m of [o.material].flat() as Material[]) {
      // its pictures (a glTF's map, normal map…), which a material does not free with itself
      for (const v of Object.values(m)) if (v instanceof Texture) v.dispose();
      m.dispose();
    }
  });
}
