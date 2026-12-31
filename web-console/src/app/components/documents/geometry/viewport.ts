import { MOUSE, TOUCH, BoxHelper, BufferGeometry, BufferAttribute, Color, Group, Mesh, MeshStandardMaterial, NeutralToneMapping, OrthographicCamera, PerspectiveCamera, Plane, Raycaster, Scene, Vector2, Vector3, WebGLRenderer, HemisphereLight, DirectionalLight, type Ray, type Object3D, type Box3 } from 'three';
import { OrbitControls } from 'three/addons/controls/OrbitControls.js';
import type { PreviewViewState } from '../../../../presentation/right-panel/preview-view-state';
import { GEOMETRY_LIMITS as L, GeometryError } from './limits';
import type { GeometryLodLevel } from './lod-data';
import { createStructure } from './structure';
import { bindViewportInput } from './viewport-input';
import { createAxisNavigation, type AxisLabels } from './axes';
import { viewFrame, type UpAxis } from './view-frame';
import { createDisplayQuality } from './display-quality';
import { createDrawBatches } from './draw-batches';
import { createSection, createSectionHighlight, pickGeometry, type Section } from './section';
import type { createOutlines, OutlineStatus } from './outlines';
export type { Part } from './structure';

type Saved = NonNullable<PreviewViewState['geometry']>;
export type NavigationMode = NonNullable<Saved['navigationMode']>;
export type Projection = NonNullable<Saved['camera']>['projection'];
export type StandardView = 'isometric' | 'front' | 'back' | 'left' | 'right' | 'top' | 'bottom';
let activeContexts = 0;
// Source bounds are limited to ±coordinate, then recentered once. Retain
// the same shader variant with a plane outside all admitted surfaces.
const uncutPlanes = [new Plane(new Vector3(1, 0, 0), 4 * L.coordinate)];
function studioLighting(scene: Scene) {
  scene.add(new HemisphereLight(0xffffff, 0x667080, .6));
  const light = new DirectionalLight(0xffffff, 3); light.position.set(-3, 6, 4); scene.add(light);
  const fill = new DirectionalLight(0xdce9ff, 1.5); fill.position.set(4, 2, -3); scene.add(fill);
}
/** Demand-owned context and shader preparation can overlap source import. No
 * model is drawn, copied or admitted by the trusted three-vertex warmup. */
export function prepareGeometryGraphics(generated: boolean, lost: () => void, options?: { visible?: boolean }) {
  if (activeContexts >= L.owners) throw new GeometryError('capacity'); let renderer: WebGLRenderer;
  try { renderer = new WebGLRenderer({ antialias: true, alpha: true, powerPreference: 'high-performance' }); }
  catch { throw new GeometryError('webgl'); }
  const gl = renderer.getContext();
  if (!('fenceSync' in gl)) { renderer.dispose(); renderer.forceContextLoss(); throw new GeometryError('webgl'); }
  activeContexts++; renderer.toneMapping = NeutralToneMapping; renderer.clippingPlanes = uncutPlanes;
  let disposed = false, warm: BufferGeometry | undefined, material: MeshStandardMaterial | undefined;
  const releaseWarm = () => { warm?.dispose(); material?.dispose(); warm = undefined; material = undefined; };
  const contextLost = (event: Event) => { event.preventDefault(); dispose(); lost(); };
  renderer.domElement.addEventListener('webglcontextlost', contextLost);
  function dispose() {
    if (disposed) return; disposed = true;
    renderer.domElement.removeEventListener('webglcontextlost', contextLost); releaseWarm();
    activeContexts--; renderer.dispose(); renderer.forceContextLoss(); renderer.domElement.remove();
  }
  try {
    if (generated && options?.visible !== false) {
      const scene = new Scene(); studioLighting(scene);
      warm = new BufferGeometry().setAttribute('position', new BufferAttribute(new Float32Array([0,0,0, 1,0,0, 0,1,0]), 3)); warm.computeVertexNormals();
      material = new MeshStandardMaterial({ metalness: .05, roughness: .65 }); scene.add(new Mesh(warm, material));
      renderer.compile(scene, new OrthographicCamera(-1, 1, 1, -1, .001, 1000));
    }
  } catch { dispose(); throw new GeometryError('webgl'); }
  return { renderer, gl, dispose, adopt(scene: Scene, camera: PerspectiveCamera | OrthographicCamera) {
    renderer.domElement.removeEventListener('webglcontextlost', contextLost); renderer.compile(scene, camera); releaseWarm();
  } };
}

/** Mounted view owns every graphics resource. Source bytes belong to the content owner. */
export function mountGeometry(container: HTMLElement, object: Object3D, bounds: Box3, saved: Saved | undefined, labels: AxisLabels & { canvas: string }, change: (state: Omit<Saved, 'copyId'>) => void, lost: () => void, options?: { generated: boolean; visible?: boolean; pendingPreview?: boolean; provisional?: boolean; lod?: GeometryLodLevel; upAxis?: UpAxis; onInteraction?: (active: boolean) => void; onFirstGpuReady?: () => void; graphics?:ReturnType<typeof prepareGeometryGraphics>; materialPrimitives?: ReadonlySet<Object3D> }) {
  let visible = options?.visible !== false;
  const graphics = options?.graphics ?? prepareGeometryGraphics(options?.generated === true, lost, { visible }), renderer = graphics.renderer, gl = graphics.gl;
  const canvas = renderer.domElement; canvas.tabIndex = 0; canvas.setAttribute('role', 'img'); canvas.setAttribute('aria-label', labels.canvas);
  canvas.dataset.geometryCompleteness = options?.provisional ? 'preview' : 'complete';
  canvas.dataset.geometryLod = options?.provisional ? options.lod === 1 ? 'medium' : 'coarse' : 'full';
  let pendingDraw: WebGLSync | null = null;
  let presentationFrame = 0, firstSubmitted = false, firstReady = false;
  let outlines: ReturnType<typeof createOutlines> | undefined, outlineRequest = 0, outlinesWanted = saved?.outlines !== false;
  if (canvas.parentElement !== container) container.append(canvas);
  const scene = new Scene(), centered = new Group();
  const convention = viewFrame(options?.upAxis ?? 'z');
  let camera: PerspectiveCamera | OrthographicCamera = new OrthographicCamera(-1, 1, 1, -1, 0.001, 1000); camera.up.copy(convention.up);
  const contentBounds = bounds.clone(), center = bounds.getCenter(new Vector3());
  const section = createSection(contentBounds, center, saved?.section);
  const sectionHighlight = createSectionHighlight();
  renderer.clippingPlanes = section.value.enabled ? section.planes : uncutPlanes;
  let radius = Math.max(bounds.getSize(new Vector3()).length() / 2, 1e-6);
  centered.position.copy(center).negate(); centered.add(object); scene.add(centered);
  centered.updateMatrixWorld(true);
  studioLighting(scene);
  let controls: OrbitControls<PerspectiveCamera | OrthographicCamera> = new OrbitControls(camera, canvas);
  let minimumDistance = radius / 100, maximumDistance = radius * 100;
  let zoomGuard: ReturnType<typeof setTimeout> | undefined;
  let surfaceAnchor: { ray: Ray; near: number; point: Vector3 } | undefined;
  const clearZoomGuard = () => {
    if (zoomGuard === undefined) return;
    clearTimeout(zoomGuard); zoomGuard = undefined;
    controls.minDistance = minimumDistance;
  };
  const invalidateZoomAnchor = () => { clearZoomGuard(); surfaceAnchor = undefined; };
  const orbitUp = camera.up.clone();
  let navigationMode: NavigationMode = saved?.navigationMode === 'pan' ? 'pan' : 'orbit';
  const configureNavigation = () => { controls.mouseButtons.LEFT = navigationMode === 'pan' ? MOUSE.PAN : MOUSE.ROTATE; controls.touches.ONE = navigationMode === 'pan' ? TOUCH.PAN : TOUCH.ROTATE; };
  const configureControls = () => { controls.enabled = visible; controls.enableDamping = false; controls.zoomToCursor = true; configureNavigation(); controls.listenToKeyEvents(canvas); };
  const configureZoom = () => {
    controls.minDistance = minimumDistance; controls.maxDistance = maximumDistance;
    if (!(camera instanceof OrthographicCamera)) return;
    const height = camera.top - camera.bottom;
    controls.minZoom = height / (2 * Math.tan(Math.PI / 8) * maximumDistance);
    controls.maxZoom = height / (2 * Math.tan(Math.PI / 8) * Math.max(minimumDistance, 1e-12));
  };
  configureControls(); configureZoom();
  const axisCamera = new PerspectiveCamera(45, 1, 0.01, 10);
  canvas.setAttribute('aria-description', labels.axes);
  const navigation = createAxisNavigation(container, labels, convention.axisViews, {
    navigate(view) { options?.onInteraction?.(false); orient(view); },
    orbitStart() { turntable(); if (restorePerspective()) { synchronizeOrbit(controls.target.clone()); updateClipping(); } started(); },
    // The same angular speed as a canvas orbit drag.
    orbit(dx, dy) { const scale = 2 * Math.PI * controls.rotateSpeed / viewportHeight; controls.rotateLeft(dx * scale); controls.rotateUp(dy * scale); },
    orbitEnd() { ended(); },
  });
  const highlight = new BoxHelper(object, new Color(0xffbd45)); highlight.visible = false; scene.add(highlight);
  const structure = createStructure(object, center, saved, options?.materialPrimitives);
  const quality = options?.provisional ? undefined : createDisplayQuality(object);
  const batches = options?.provisional ? undefined : createDrawBatches(object, options?.generated === true);
  let frame = 0, disposed = false, initial = true, restoring = true, inputDrawQueued = false;
  let sectionDrawDeadline = -Infinity, fenceRecheck: ReturnType<typeof setTimeout> | undefined;
  let moving = true, refinement: ReturnType<typeof setTimeout> | undefined, drawingRatio = 0, drawingWidth = 0, drawingHeight = 0;
  let backgroundPending=options?.pendingPreview===true;
  let releaseBackground: (() => void) | undefined;
  const backgroundDone = backgroundPending ? new Promise<void>(resolve => { releaseBackground = resolve; }) : Promise.resolve();
  let cameraDirty = false, interacting = false, lastPublished = -Infinity, publication: ReturnType<typeof setTimeout> | undefined;
  const projection = (): Projection => camera instanceof OrthographicCamera ? 'orthographic' : 'perspective';
  const verticalSpan = () => camera instanceof OrthographicCamera ? (camera.top - camera.bottom) / camera.zoom : 2 * camera.position.distanceTo(controls.target) * Math.tan(camera.fov * Math.PI / 360) / camera.zoom;
  const snapshot = (): Omit<Saved, 'copyId'> => ({ camera: { position: camera.position.toArray(), target: controls.target.toArray(), up: camera.up.toArray(), ...(camera instanceof OrthographicCamera ? { projection: 'orthographic', verticalSpan: verticalSpan() } : { projection: 'perspective' }) }, ...structure.snapshot(), outlines: outlinesWanted, ...(navigationMode === 'pan' ? { navigationMode } : {}), section: section.value });
  const emit = (publish = change) => {
    if (disposed || restoring || initial) return;
    clearTimeout(publication); publication = undefined; cameraDirty = false; lastPublished = performance.now(); rememberPose(); publish(snapshot());
  };
  const flush = (publish = change) => { if (!disposed && poseChanged()) cameraDirty = true; if (cameraDirty) emit(publish); };
  const updateNavigation = () => {
    axisCamera.position.copy(camera.position).sub(controls.target).normalize().multiplyScalar(3.5); axisCamera.up.copy(camera.up); axisCamera.lookAt(0, 0, 0);
    axisCamera.updateMatrixWorld(true); navigation.update(axisCamera, Math.min(144, viewportWidth, viewportHeight));
  };
  const draw = () => {
    frame = 0;
    clearTimeout(fenceRecheck); fenceRecheck = undefined;
    if (disposed || !visible) return;
    // At most one submitted frame per owner. Coalesce new camera poses while
    // the GPU is busy instead of accumulating obsolete full-resolution frames.
    if (pendingDraw) {
      const status = gl.clientWaitSync(pendingDraw, 0, 0);
      if (status === gl.TIMEOUT_EXPIRED) {
        if (performance.now() < sectionDrawDeadline) fenceRecheck = setTimeout(draw, 2);
        else frame = requestAnimationFrame(draw);
        return;
      }
      gl.deleteSync(pendingDraw); pendingDraw = null;
      if (status === gl.WAIT_FAILED) { dispose(); lost(); return; }
      notifyFirstReady();
    }
    sectionDrawDeadline = -Infinity;
    const width = viewportWidth, height = viewportHeight;
    const ratio = moving ? Math.min(viewportRatio, .5, Math.sqrt(L.movingPixels / (width * height))) : viewportRatio;
    if (drawingRatio !== ratio || drawingWidth !== width || drawingHeight !== height) {
      renderer.setDrawingBufferSize(width, height, ratio); drawingRatio = ratio; drawingWidth = width; drawingHeight = height;
    }
    renderer.setViewport(0, 0, width, height); renderer.autoClear = true;
    if (quality && batches) quality.draw(scene, moving, camera, width, height, () => batches.draw(() => renderer.render(scene, camera)), section.planes[0]);
    else renderer.render(scene, camera);
    canvas.dataset.geometryQuality = options?.provisional ? 'preview' : moving ? 'interactive' : 'complete';
    updateNavigation();
    pendingDraw = gl.fenceSync(gl.SYNC_GPU_COMMANDS_COMPLETE, 0);
    if (!pendingDraw) { dispose(); lost(); return; }
    gl.flush();
    if (!firstSubmitted && options?.onFirstGpuReady) { firstSubmitted = true; presentationFrame = requestAnimationFrame(checkFirstReady); }
  };
  function notifyFirstReady() { if (firstSubmitted && !firstReady && !disposed && visible) { firstReady = true; cancelAnimationFrame(presentationFrame); presentationFrame = 0; options?.onFirstGpuReady?.(); } }
  function checkFirstReady() {
    presentationFrame = 0; if (disposed || firstReady || !visible) return;
    if (!pendingDraw) { notifyFirstReady(); return; }
    const status = gl.clientWaitSync(pendingDraw, 0, 0);
    if (status === gl.TIMEOUT_EXPIRED) presentationFrame = requestAnimationFrame(checkFirstReady);
    else if (status === gl.WAIT_FAILED) { dispose(); lost(); }
    else notifyFirstReady();
  }
  const render = () => { if (!disposed && visible && !frame && fenceRecheck === undefined) frame = requestAnimationFrame(draw); };
  const refine = () => {
    clearTimeout(refinement); refinement = undefined;
    if (disposed || !visible || interacting || !moving || backgroundPending) return;
    refinement = setTimeout(() => { refinement = undefined; if (!disposed) { moving = false; render(); } }, L.refineDelayMs);
  };
  const renderInput = () => {
    if (inputDrawQueued) return; inputDrawQueued = true;
    queueMicrotask(() => { inputDrawQueued = false; if (disposed || !visible) return; cancelAnimationFrame(frame); frame = 0; draw(); });
  };
  const renderMoving = (urgent = false) => {
    moving = true; canvas.dataset.geometryQuality = options?.provisional ? 'preview' : 'interactive'; refine();
    if (urgent) renderInput(); else render();
  };
  let tinted: Object3D | undefined;
  const updateHighlight = () => {
    const item = structure.selectedObject;
    const tint = section.value.enabled ? item : undefined;
    if (tint !== tinted) { tinted = tint; sectionHighlight.set(tint); }
    highlight.visible = !!item && !section.value.enabled;
    for (let ancestor = item; ancestor; ancestor = ancestor.parent ?? undefined) if (!ancestor.visible) highlight.visible = false;
    if (item && highlight.visible) highlight.setFromObject(item);
  };
  const select = (id?: string) => {
    if (options?.provisional) return;
    if (!structure.select(id)) return;
    updateHighlight(); renderMoving(); emit();
  };
  const updateClipping = () => {
    const contentCenter = contentBounds.getCenter(new Vector3()).sub(center);
    const far = Math.max(radius * 1000, camera.position.distanceTo(contentCenter) + radius * 2, camera.position.distanceTo(controls.target) + radius * 2);
    if (camera.far !== far) { camera.far = far; camera.updateProjectionMatrix(); }
  };
  const setOrthographicSpan = (span: number) => {
    if (!(camera instanceof OrthographicCamera)) return;
    const aspect = viewportWidth / viewportHeight || 1;
    camera.top = span / 2; camera.bottom = -span / 2; camera.left = -span * aspect / 2; camera.right = span * aspect / 2; camera.zoom = 1;
  };
  const setNavigationMode = (value: NavigationMode) => {
    if (disposed || value === navigationMode) return;
    navigationMode = value; configureNavigation(); emit();
  };
  const setProjection = (value: Projection) => {
    if (disposed || value === projection()) return;
    invalidateZoomAnchor(); autoPerspective = false;
    const target = controls.target.clone();
    replaceCamera(value); synchronizeOrbit(target); updateClipping(); renderMoving(); emit();
  };
  /** Keeps target, up axis, direction and the vertical span at the target plane. */
  const replaceCamera = (value: Projection) => {
    const target = controls.target, direction = camera.position.clone().sub(target), up = camera.up.clone(), span = verticalSpan();
    const position = camera.position.clone(), near = camera.near, far = camera.far;
    if (value === 'orthographic') { camera = new OrthographicCamera(); setOrthographicSpan(span); }
    else { camera = new PerspectiveCamera(45, viewportWidth / viewportHeight || 1); position.copy(direction).normalize().multiplyScalar(span / (2 * Math.tan(Math.PI / 8))).add(target); }
    camera.position.copy(position); camera.up.copy(up); camera.near = near; camera.far = far; camera.updateProjectionMatrix();
    maximumDistance = Math.max(maximumDistance, camera.position.distanceTo(target));
  };
  // Blender's Auto Perspective: an axis view entered from perspective shows
  // orthographic, and the next orbit or Isometric returns to perspective.
  // An orthographic projection the user chose stays orthographic.
  let autoPerspective = false;
  const restorePerspective = () => {
    if (!autoPerspective) return false;
    autoPerspective = false; replaceCamera('perspective'); return true;
  };
  /** Standard views change direction only. The target and the zoom at its
   * plane stay, so a zoomed-in selection remains in view. */
  const orient = (view: StandardView) => {
    if (disposed) return;
    invalidateZoomAnchor();
    const target = controls.target.clone(), distance = camera.position.distanceTo(target);
    camera.position.copy(convention.directions[view]).normalize().multiplyScalar(distance).add(target); camera.up.copy(convention.viewUp(view));
    if (view === 'isometric') restorePerspective();
    else if (camera instanceof PerspectiveCamera) { replaceCamera('orthographic'); autoPerspective = true; }
    if (camera instanceof OrthographicCamera) {
      // Orthographic depth is free. Keep the eye outside all content so the near plane cuts nothing.
      const clearance = target.distanceTo(contentBounds.getCenter(new Vector3()).sub(center)) + radius * 2;
      if (distance < clearance) camera.position.sub(target).setLength(clearance).add(target);
      maximumDistance = Math.max(maximumDistance, camera.position.distanceTo(target));
    }
    camera.updateProjectionMatrix(); synchronizeOrbit(target); updateClipping(); renderMoving(); emit();
  };
  const frameBounds = (box: Box3, view?: StandardView, orthographic = false) => {
    if (box.isEmpty()) return;
    invalidateZoomAnchor();
    const frameRadius = Math.max(box.getSize(new Vector3()).length() / 2, 1e-9);
    const aspect = viewportWidth / viewportHeight || 1, distance = frameRadius / Math.sin(Math.PI / 8) / Math.min(1, aspect) * 1.1;
    const direction = view ? convention.directions[view].clone() : camera.position.clone().sub(controls.target);
    const target = box.getCenter(new Vector3());
    if (orthographic && camera instanceof PerspectiveCamera) camera = new OrthographicCamera();
    camera.position.copy(direction).normalize().multiplyScalar(distance).add(target);
    if (view) camera.up.copy(convention.viewUp(view));
    if (camera instanceof OrthographicCamera) setOrthographicSpan(frameRadius * 2 / Math.min(1, aspect) * 1.1);
    minimumDistance = frameRadius / 100; maximumDistance = Math.max(radius * 100, distance);
    camera.near = Math.max(Math.min(radius, frameRadius) / 10_000, 1e-12); camera.updateProjectionMatrix(); synchronizeOrbit(target); updateClipping(); renderMoving(); emit();
  };
  const fit = () => frameBounds(section.frame(structure.bounds(object, true)));
  const reset = () => { autoPerspective = false; frameBounds(contentBounds.clone().translate(center.clone().negate()), 'isometric', true); };
  const focus = () => { if (structure.selectedObject) frameBounds(section.frame(structure.bounds(structure.selectedObject, true))); };
  const changeSection = (apply: () => void) => {
    if (disposed || !visible || options?.provisional) return;
    invalidateZoomAnchor(); apply();
    renderer.clippingPlanes = section.value.enabled ? section.planes : uncutPlanes;
    sectionDrawDeadline = performance.now() + 16;
    updateHighlight();
    if (viewportWidth * viewportHeight * viewportRatio ** 2 <= L.movingPixels) renderInput();
    else renderMoving(true);
    emit();
  };
  const updateSection = (value: Section) => changeSection(() => section.set(value));
  const resetSection = () => changeSection(section.reset);
  let visibleBounds: Box3 | undefined;
  const structureAction = (action: () => boolean) => {
    if (!action()) return;
    visibleBounds = undefined;
    invalidateZoomAnchor();
    outlines?.sync(); updateHighlight(); renderMoving(); emit();
  };
  const visibility = (id: string, visible: boolean) => structureAction(() => structure.visibility(id, visible));
  /** Blender's H, Shift+H and Alt+H. Selection stays for the parts tree. */
  const hide = (target: 'selected' | 'unselected' | 'reveal') => {
    if (options?.provisional) return;
    const selected = structure.selected;
    if (target === 'reveal') structureAction(structure.showAll);
    else if (selected) structureAction(target === 'selected' ? () => structure.visibility(selected, false) : structure.hideUnselected);
  };
  const toggleIsolation = () => {
    if (options?.provisional) return;
    const target = structure.snapshot().isolation?.target;
    structureAction(target && (!structure.selected || target === structure.selected) ? structure.restore : structure.isolate);
  };
  const setOutlines = async (enabled: boolean): Promise<OutlineStatus> => {
    if (options?.provisional) return 'off';
    const request = ++outlineRequest;
    if (disposed) return 'off'; outlinesWanted = enabled; emit();
    try {
      if (!visible) return 'off';
      if (!outlines && !enabled) return 'off';
      if (enabled && backgroundPending) await backgroundDone;
      if (disposed || !visible || request !== outlineRequest) return 'off';
      if (!outlines) {
        const { createOutlines } = await import('./outlines');
        if (disposed || !visible || request !== outlineRequest) return 'off';
        outlines ??= createOutlines(object, () => getComputedStyle(container).getPropertyValue('--geometry-outline').trim(), options);
        centered.add(outlines.group);
      }
      const status = await outlines.set(enabled);
      if (disposed || request !== outlineRequest) return 'off';
      outlinesWanted = status === 'on'; render(); emit(); return status;
    } catch {
      if (disposed || request !== outlineRequest) return 'off';
      outlinesWanted = false; emit(); return 'failed';
    }
  };
  const resize = () => {
    if (disposed || !visible) return;
    const width = Math.max(1, Math.min(container.clientWidth, 4096)), height = Math.max(1, Math.min(container.clientHeight, 4096));
    const pixelRatio = Math.min(globalThis.devicePixelRatio || 1, 2, Math.sqrt(L.canvasPixels / (width * height)));
    if (width === viewportWidth && height === viewportHeight && pixelRatio === viewportRatio) return;
    invalidateZoomAnchor();
    viewportWidth = width; viewportHeight = height; viewportRatio = pixelRatio;
    // The next draw applies the latest size, DPR and display quality together.
    // Do not allocate a full-resolution buffer that the first coarse draw discards.
    canvas.style.width = `${width}px`; canvas.style.height = `${height}px`;
    if (camera instanceof PerspectiveCamera) camera.aspect = width / height;
    else { const span = camera.top - camera.bottom; camera.left = -span * width / height / 2; camera.right = span * width / height / 2; }
    camera.updateProjectionMatrix();
    if (initial) { initial = false; reset();
      const pose = saved?.camera, cameraLimit = Math.max(L.coordinate, radius * 2000);
      const vector = (values: unknown, limit: number): values is [number, number, number] => Array.isArray(values) && values.length === 3 && values.every(value => Number.isFinite(value) && Math.abs(value) <= limit);
      if (pose && (pose.projection === 'perspective' || pose.projection === 'orthographic') && Number.isFinite(cameraLimit) && vector(pose.position, cameraLimit) && vector(pose.target, cameraLimit) && vector(pose.up, L.coordinate)) {
        const position = new Vector3().fromArray(pose.position), target = new Vector3().fromArray(pose.target), up = new Vector3().fromArray(pose.up);
        const distance = position.distanceTo(target);
        const spanDistance = pose.projection === 'orthographic' ? (typeof pose.verticalSpan === 'number' && Number.isFinite(pose.verticalSpan) ? pose.verticalSpan / (2 * Math.tan(Math.PI / 8)) : NaN) : distance;
        if (distance > 1e-12 && distance < radius * 1000 && up.lengthSq() > 0 && Number.isFinite(spanDistance) && spanDistance >= 1e-12 && spanDistance < radius * 1000) {
          if (pose.projection === 'orthographic') { camera = new OrthographicCamera(); setOrthographicSpan(pose.verticalSpan); }
          else camera = new PerspectiveCamera(45, width / height);
          camera.position.copy(position); camera.up.copy(up).normalize();
          minimumDistance = Math.min(radius / 100, distance / 100, spanDistance / 100); maximumDistance = Math.max(radius * 100, distance, spanDistance);
          camera.near = Math.max(Math.min(radius, distance, spanDistance) / 10_000, 1e-12); camera.updateProjectionMatrix(); synchronizeOrbit(target); updateClipping();
        }
      }
    }
    renderMoving();
  };
  let viewportWidth = 0, viewportHeight = 0, viewportRatio = 0;
  const observedPosition = camera.position.clone(), observedTarget = controls.target.clone(), observedRotation = camera.quaternion.clone();
  let observedZoom = camera.zoom, observedProjection = projection();
  const rememberPose = () => { observedPosition.copy(camera.position); observedTarget.copy(controls.target); observedRotation.copy(camera.quaternion); observedZoom = camera.zoom; observedProjection = projection(); };
  const poseChanged = () => !observedPosition.equals(camera.position) || !observedTarget.equals(controls.target) || !observedRotation.equals(camera.quaternion) || observedZoom !== camera.zoom || observedProjection !== projection();
  const changed = () => {
    if (disposed || !visible) return;
    rememberPose();
    updateClipping(); renderMoving(true); if (restoring || disposed) return;
    cameraDirty = true;
    if (interacting) return;
    const remaining = 100 - (performance.now() - lastPublished);
    if (remaining <= 0) emit();
    else publication ??= setTimeout(() => { publication = undefined; flush(); }, remaining);
  };
  const observePose = () => {
    if (!disposed && visible && poseChanged()) changed();
  };
  const inputFinished = () => { if (!visible) return; if (!interacting) options?.onInteraction?.(false); queueMicrotask(observePose); };
  const started = () => { if (!visible) return; interacting = true; options?.onInteraction?.(true); clearTimeout(refinement); refinement = undefined; observePose(); clearTimeout(publication); publication = undefined; };
  const ended = () => { if (!visible) return; observePose(); interacting = false; options?.onInteraction?.(false); refine(); flush(); };
  const inputMoved = () => { if (interacting) inputFinished(); };
  canvas.ownerDocument.addEventListener('pointermove', inputMoved, true);
  canvas.addEventListener('keydown', inputFinished, true);
  controls.addEventListener('change', changed);
  controls.addEventListener('start', started);
  controls.addEventListener('end', ended);
  function synchronizeOrbit(target: Vector3) {
    invalidateZoomAnchor();
    if (!orbitUp.equals(camera.up)) {
      // OrbitControls fixes its orbit-axis quaternion at construction time.
      // Recreate through its public lifecycle instead of mutating internals.
      controls.removeEventListener('change', changed); controls.removeEventListener('start', started); controls.removeEventListener('end', ended); controls.dispose();
      const position = camera.position.clone(), rotation = camera.quaternion.clone(), zoom = camera.zoom;
      controls = new OrbitControls(camera, canvas);
      camera.position.copy(position); camera.quaternion.copy(rotation); camera.zoom = zoom; camera.updateProjectionMatrix();
      orbitUp.copy(camera.up); configureControls(); controls.addEventListener('change', changed); controls.addEventListener('start', started); controls.addEventListener('end', ended);
    } else controls.object = camera;
    configureZoom(); controls.target.copy(target);
    controls.removeEventListener('change', changed);
    try { controls.update(); } finally { controls.addEventListener('change', changed); }
    rememberPose();
  }
  const observer = new ResizeObserver(resize); observer.observe(container);
  // A resolution media query changes when moving between displays or zooming,
  // even when ResizeObserver sees no CSS-size change. Re-arm for the new DPR.
  let resolution: MediaQueryList;
  const resolutionChanged = () => { if (disposed) return; resolution.removeEventListener('change', resolutionChanged); watchResolution(); resize(); };
  const watchResolution = () => { resolution = matchMedia(`(resolution: ${globalThis.devicePixelRatio || 1}dppx)`); resolution.addEventListener('change', resolutionChanged); };
  watchResolution();
  const themeObserver = new MutationObserver(() => { if (!disposed && visible && outlines?.enabled) { outlines.recolor(); render(); } });
  themeObserver.observe(document.documentElement, { attributes: true, attributeFilter: ['data-theme', 'class', 'style'] });
  const raycaster = new Raycaster();
  const cursor = new Vector2(), zoomPlane = new Plane(), zoomPoint = new Vector3(), rayDelta = new Vector3();
  const castPointer = (clientX: number, clientY: number) => {
    const rect = canvas.getBoundingClientRect();
    if (!rect.width || !rect.height) return false;
    camera.updateMatrixWorld();
    raycaster.setFromCamera(cursor.set((clientX - rect.left) / rect.width * 2 - 1, -(clientY - rect.top) / rect.height * 2 + 1), camera);
    const alongView = camera.getWorldDirection(zoomPlane.normal).dot(raycaster.ray.direction);
    raycaster.near = camera.near / alongView; raycaster.far = camera.far / alongView;
    return true;
  };
  const selectPointer = (event: PointerEvent) => {
    if (options?.provisional || !castPointer(event.clientX, event.clientY)) return;
    const hit = pickGeometry(object, raycaster, section.retains);
    select(hit ? structure.occurrenceIds.get(hit.object) : undefined);
  };
  const pickZoomSurface = () => {
    const { ray, near, far } = raycaster;
    if (surfaceAnchor) {
      const tolerance = 32 * Number.EPSILON;
      const roundoff = tolerance * Math.max(ray.origin.length(), surfaceAnchor.ray.origin.length(), 1e-12);
      const travel = rayDelta.subVectors(ray.origin, surfaceAnchor.ray.origin).dot(surfaceAnchor.ray.direction);
      const depth = rayDelta.subVectors(surfaceAnchor.point, ray.origin).dot(ray.direction);
      // Same directed line, to floating-point roundoff, with no newly exposed
      // interval before the prior near plane. Reuse only admitted surface hits.
      if (travel >= 0 && travel + near >= surfaceAnchor.near - roundoff && depth >= near && depth <= far
        && ray.direction.distanceToSquared(surfaceAnchor.ray.direction) <= tolerance ** 2
        && rayDelta.subVectors(ray.origin, surfaceAnchor.ray.origin).addScaledVector(surfaceAnchor.ray.direction, -travel).lengthSq() <= roundoff ** 2)
        return surfaceAnchor.point;
    }
    const point = pickGeometry(object, raycaster, section.retains)?.point;
    surfaceAnchor = point ? { ray: ray.clone(), near, point } : undefined;
    return point;
  };
  const guardZoom = (clientX: number, clientY: number) => {
    clearZoomGuard();
    if (!(camera instanceof PerspectiveCamera) || !castPointer(clientX, clientY)) return;
    zoomPlane.setFromNormalAndCoplanarPoint(zoomPlane.normal, controls.target);
    const hit = options?.provisional ? undefined : pickZoomSurface();
    const anchor = hit ?? raycaster.ray.intersectPlane(zoomPlane, zoomPoint);
    const factor = zoomPlane.normal.dot(raycaster.ray.direction);
    if (!anchor || factor <= 0) return;
    const travel = Math.max(0, rayDelta.subVectors(anchor, raycaster.ray.origin).dot(raycaster.ray.direction) - camera.near * 2 / factor);
    controls.minDistance = Math.max(minimumDistance, camera.position.distanceTo(controls.target) - travel);
    zoomGuard = setTimeout(clearZoomGuard, 0);
  };
  function turntable() {
    if (camera.up.equals(convention.up)) return;
    const target = controls.target.clone(), offset = camera.position.clone().sub(target);
    // Pole views use a screen up perpendicular to the up axis. Nudge exact
    // poles toward Front before restoring the turntable axis, preserving the
    // top/bottom screen heading.
    if (offset.clone().cross(convention.up).length() < offset.length() * 1e-6) camera.position.addScaledVector(convention.directions.front, offset.length() * 1e-6);
    camera.up.copy(convention.up);
    synchronizeOrbit(target);
  }
  /** Blender's keypad orbit: turntable about the up axis, leaving Auto Perspective. */
  const orbitStep = (rotate: () => void) => {
    turntable(); if (restorePerspective()) synchronizeOrbit(controls.target.clone());
    rotate(); inputFinished();
  };
  // Blender's keypad pan steps in region pixels.
  const panSteps = { left: [32, 0], right: [-32, 0], up: [0, 25], down: [0, -25] } as const;
  const input = bindViewportInput(canvas, navigation.element, {
    visible: () => visible && !disposed,
    controls: () => controls,
    turntable,
    orbitStarted() {
      // The active gesture keeps its controls, which adopt the new camera.
      if (restorePerspective()) { synchronizeOrbit(controls.target.clone()); updateClipping(); renderMoving(true); }
    },
    select: selectPointer,
    guardZoom,
    clearZoomGuard,
    shortcut(action) {
      switch (action.kind) {
        case 'view': orient(action.view); break;
        case 'fit': fit(); break;
        case 'focus': focus(); break;
        case 'projection': setProjection(projection() === 'orthographic' ? 'perspective' : 'orthographic'); break;
        case 'isolate': toggleIsolation(); break;
        case 'hide': hide(action.target); break;
        case 'orbit': {
          const step = Math.PI / 12, direction = action.direction;
          orbitStep(() => direction === 'left' || direction === 'right' ? controls.rotateLeft(direction === 'left' ? step : -step) : controls.rotateUp(direction === 'up' ? step : -step));
          break;
        }
        case 'opposite': {
          // An axis view flips to its opposite, keeping the pole heading.
          // Any other view turns half way about the up axis.
          const view = convention.aligned(camera.position.clone().sub(controls.target));
          if (view) orient(convention.opposites[view]); else orbitStep(() => controls.rotateLeft(Math.PI));
          break;
        }
        case 'pan': { invalidateZoomAnchor(); const [x, y] = panSteps[action.direction]; controls.pan(x, y); inputFinished(); break; }
        case 'zoom': {
          // Keypad zoom keeps the view center, unlike the wheel.
          invalidateZoomAnchor(); controls.zoomToCursor = false;
          try { if (action.direction === 'in') controls.dollyIn(1 / 1.2); else controls.dollyOut(1 / 1.2); } finally { controls.zoomToCursor = true; }
          inputFinished(); break;
        }
      }
    },
    cancelNavigation() {
      controls.disconnect(); controls.connect(canvas); controls.listenToKeyEvents(canvas);
      if (interacting) ended();
    },
  });
  const contextLost = (event: Event) => { event.preventDefault(); dispose(); lost(); };
  canvas.addEventListener('webglcontextlost', contextLost);
  const setVisible = (value: boolean) => {
    if (disposed || value === visible) return;
    invalidateZoomAnchor();
    if (!value) flush();
    if (disposed) return;
    visible = value; controls.enabled = value;
    if (!value) {
      cancelAnimationFrame(frame); frame = 0; cancelAnimationFrame(presentationFrame); presentationFrame = 0;
      clearTimeout(fenceRecheck); fenceRecheck = undefined; sectionDrawDeadline = -Infinity;
      clearTimeout(refinement); refinement = undefined; clearTimeout(publication); publication = undefined;
      input.cancel(); navigation.cancel(); interacting = false; options?.onInteraction?.(false);
      return;
    }
    resolution.removeEventListener('change', resolutionChanged); watchResolution();
    restoring = true;
    try { resize(); } finally { restoring = false; }
    outlines?.recolor(); updateHighlight(); renderMoving(); emit();
  };
  function dispose() { retire(false); }
  function retire(keepGraphics: boolean) {
    if (disposed) return; flush(); if (disposed) return;
    disposed = true; outlineRequest++; releaseBackground?.(); releaseBackground = undefined; outlines?.dispose(); quality?.dispose(); batches?.dispose(); clearTimeout(refinement); clearTimeout(publication); cancelAnimationFrame(frame); cancelAnimationFrame(presentationFrame); observer.disconnect(); themeObserver.disconnect(); resolution.removeEventListener('change', resolutionChanged);
    clearTimeout(fenceRecheck);
    input.dispose(); canvas.removeEventListener('webglcontextlost', contextLost);
    surfaceAnchor = undefined;
    canvas.ownerDocument.removeEventListener('pointermove', inputMoved, true); canvas.removeEventListener('keydown', inputFinished, true);
    controls.removeEventListener('change', changed); controls.removeEventListener('start', started); controls.removeEventListener('end', ended); controls.dispose();
    sectionHighlight.clear(); renderer.clippingPlanes = [];
    highlight.geometry.dispose(); highlight.material.dispose();
    if (pendingDraw) { gl.deleteSync(pendingDraw); pendingDraw = null; }
    navigation.dispose(); if (!keepGraphics) graphics.dispose(); centered.remove(object);
    return keepGraphics ? graphics : undefined;
  }
  try {
    graphics.adopt(scene,camera);
    resize();
    if (visible) updateNavigation(); updateHighlight();
    restoring = false; emit();
  } catch (error) { dispose(); throw error; }
  return { parts: structure.parts, fit, orient, reset, focus, select, visibility, setVisible, inspect: structure.inspect,
    updateSection, resetSection, get section() { return section.value; },
    get sectionEmpty() {
      if (!section.value.enabled) return false;
      visibleBounds ??= structure.bounds(object, true);
      return !visibleBounds.isEmpty() && section.frame(visibleBounds.clone()).isEmpty();
    },
    get viewportSize() { return { clientWidth: viewportWidth, clientHeight: viewportHeight }; },
    get focusedAxis() { return navigation.focusedAxis; }, focusAxis: navigation.focusAxis,
    setNavigationMode, get navigationMode() { return navigationMode; },
    setOutlines, setProjection, refreshPreview: () => { backgroundPending=false;releaseBackground?.();releaseBackground=undefined;quality?.refresh();if(moving){refine();render();} }, get projection() { return projection(); },
    toggleIsolation, showAll: () => structureAction(structure.showAll),
    relabel: (value: AxisLabels & { canvas: string }) => { canvas.setAttribute('aria-label', value.canvas); canvas.setAttribute('aria-description', value.axes); navigation.relabel(value); },
    refreshContent: (latestBounds: Box3, level: GeometryLodLevel) => {
      if (disposed || !options?.provisional) return;
      invalidateZoomAnchor();
      visibleBounds = undefined;
      contentBounds.copy(latestBounds); radius = Math.max(contentBounds.getSize(new Vector3()).length() / 2, 1e-6);
      // Keep the presentation origin and active gesture unchanged while the
      // whole-model tier changes. Preserve the current zoom and close limits.
      minimumDistance = Math.min(minimumDistance, radius / 100);
      maximumDistance = Math.max(maximumDistance, radius * 100);
      configureZoom(); updateClipping(); object.updateMatrixWorld(true); graphics.adopt(scene, camera);
      canvas.dataset.geometryLod = level === 0 ? 'coarse' : 'medium'; renderMoving();
    },
    handoff: () => retire(true), flush, dispose };
}
