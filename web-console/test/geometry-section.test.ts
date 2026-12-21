import { expect, it } from 'vitest';
import { Box3, Color, Group, Mesh, MeshStandardMaterial, PlaneGeometry, Raycaster, Vector3 } from 'three';
import { createSection, createSectionHighlight, pickGeometry, sectionSlider, withSectionAxis } from '../src/app/components/documents/geometry/section';

it('maps a bounded axis onto exact slider endpoints and readable precision', () => {
  const bounds = new Box3(new Vector3(0, 0, 100), new Vector3(1, 1, 104));
  const slider = sectionSlider(bounds, 'z');
  expect(slider).toMatchObject({ min: 100, max: 104, steps: 1000, format: { maximumFractionDigits: 3 } });
  expect(slider.offset(0)).toBe(100);
  expect(slider.offset(1000)).toBe(104);
  for (const position of [0, 1, 250, 999, 1000]) expect(slider.position(slider.offset(position))).toBe(position);

  const flat = new Box3(new Vector3(0, 0, 5), new Vector3(1, 1, 5));
  const zero = sectionSlider(flat, 'z');
  expect(zero.steps).toBe(0);
  expect(zero.position(5)).toBe(0);
  expect(zero.offset(0)).toBe(5);

  const million = new Box3(new Vector3(0, 0, 1e6), new Vector3(1, 1, 1e6 + 1));
  expect(sectionSlider(million, 'z')).toMatchObject({ steps: 1000, format: { maximumFractionDigits: 3 } });

  const large = new Box3(new Vector3(0, 0, 1e12), new Vector3(1, 1, 1e12 + 1e-3));
  const precise = sectionSlider(large, 'z');
  expect(precise.steps).toBe(4);
  expect(precise.format).toMatchObject({ maximumFractionDigits: 4 });
  const format = new Intl.NumberFormat('en', precise.format);
  const labels = Array.from({ length: precise.steps + 1 }, (_, position) => format.format(precise.offset(position)));
  expect(new Set(labels).size).toBe(precise.steps + 1);

  const tiny = sectionSlider(new Box3(new Vector3(0, 0, 0), new Vector3(1, 1, 1e-22)), 'z');
  const scientific = new Intl.NumberFormat('en', tiny.format);
  expect(tiny.steps).toBe(1000);
  expect(new Set(Array.from({ length: tiny.steps + 1 }, (_, position) => scientific.format(tiny.offset(position)))).size).toBe(tiny.steps + 1);

  const crossing = new Box3(new Vector3(0, 0, -1), new Vector3(1, 1, 1e-17));
  expect(sectionSlider(crossing, 'z').offset(1000)).toBe(1e-17);
});

it('recenters a section axis without changing its side or identity', () => {
  const bounds = new Box3(new Vector3(-1, -2, -3), new Vector3(3, 4, 5));
  const value = { enabled: true, axis: 'z' as const, offset: 4, reversed: true };
  expect(withSectionAxis(value, bounds, 'z')).toBe(value);
  expect(withSectionAxis(value, bounds, 'y')).toEqual({ enabled: true, axis: 'y', offset: 1, reversed: true });
});

it('uses original world offsets with a centered render graph and retains the boundary', () => {
  const bounds = new Box3(new Vector3(9000, 24, 100), new Vector3(9000.01, 24, 104));
  const center = bounds.getCenter(new Vector3());
  const section = createSection(bounds, center);
  expect(section.value).toEqual({ enabled: false, axis: 'z', offset: 102, reversed: false });
  section.set({ enabled: true, axis: 'x', offset: 9000.003, reversed: false });
  const at = new Vector3(9000.003 - center.x, 0, 0);
  expect(section.retains(at)).toBe(true);
  expect(section.retains(at.clone().addScalar(-.001))).toBe(false);
  expect(section.planes[0].distanceToPoint(at)).toBeGreaterThan(0);
  const saved = section.value;
  const other = createSection(bounds, center, { ...saved, reversed: true });
  expect(other.retains(at)).toBe(true);
  expect(other.retains(at.clone().addScalar(.001))).toBe(false);
  expect(section.retains(at.clone().addScalar(.001))).toBe(true);
  section.set({ ...saved, enabled: false }); section.set({ ...section.value, enabled: true });
  expect(section.value).toEqual(saved);
  section.set({ ...saved, axis: 'y', offset: NaN });
  expect(section.value.offset).toBe(24);
  section.reset();
  expect(section.value).toEqual({ enabled: true, axis: 'z', offset: 102, reversed: false });
});

it('clips thin axes even when the model diagonal dwarfs their extent', () => {
  const bounds = new Box3(new Vector3(), new Vector3(1e6, 1, .1));
  const section = createSection(bounds, bounds.getCenter(new Vector3()));
  for (const reversed of [false, true]) {
    section.set({ ...section.value, enabled: true, reversed });
    expect(section.retains(new Vector3())).toBe(true);
    expect(section.retains(new Vector3(0, 0, -.05))).toBe(reversed);
    expect(section.retains(new Vector3(0, 0, .05))).toBe(!reversed);
  }
});

it('keeps both sides of a zero-extent axis on the plane', () => {
  const bounds = new Box3(new Vector3(0, 0, 5), new Vector3(1, 1, 5));
  const center = bounds.getCenter(new Vector3());
  for (const reversed of [false, true]) {
    const section = createSection(bounds, center, { enabled: true, axis: 'z', offset: 5, reversed });
    expect(section.retains(new Vector3(0, 0, 1e-7))).toBe(true);
    expect(section.retains(new Vector3(0, 0, -1e-7))).toBe(true);
  }
});

it('frames off-origin bounds on either side of the plane', () => {
  const bounds = new Box3(new Vector3(9000, 0, 0), new Vector3(9004, 1, 1));
  const center = bounds.getCenter(new Vector3());
  // frame() takes boxes in the centered render-graph coordinates.
  const centered = bounds.clone().translate(center.clone().negate());
  const positive = createSection(bounds, center, { enabled: true, axis: 'x', offset: 9001, reversed: false });
  const retained = positive.frame(centered.clone());
  expect(retained.min.x).toBeCloseTo(-1, 3);
  expect(retained.max.x).toBe(2);
  const reversed = createSection(bounds, center, { enabled: true, axis: 'x', offset: 9001, reversed: true });
  const discarded = reversed.frame(centered.clone());
  expect(discarded.max.x).toBeCloseTo(-1, 3);
  expect(discarded.min.x).toBe(-2);
});

it('picks the next original hit through a clipped foreground and respects transformed parent visibility', () => {
  const bounds = new Box3(new Vector3(-2, -2, -2), new Vector3(2, 2, 2));
  const section = createSection(bounds, new Vector3(), { enabled: true, axis: 'z', offset: 0, reversed: true });
  const material = new MeshStandardMaterial(), geometry = new PlaneGeometry();
  const root = new Group(), nested = new Group();
  const front = new Mesh(geometry, material), back = new Mesh(geometry, material);
  root.add(front, nested); nested.add(back);
  nested.position.set(.2, .2, -1); nested.rotation.z = .4; nested.scale.set(-2, 3, 1);
  front.position.z = 1; root.updateMatrixWorld(true);
  const ray = new Raycaster(new Vector3(0, 0, 4), new Vector3(0, 0, -1));
  expect(pickGeometry(root, ray, () => true)?.object).toBe(front);
  expect(pickGeometry(root, ray, section.retains)?.object).toBe(back);
  nested.visible = false;
  expect(pickGeometry(root, ray, section.retains)).toBeUndefined();
  const clipped = section.frame(new Box3(new Vector3(-1, -1, .5), new Vector3(1, 1, 1)));
  expect(clipped.isEmpty()).toBe(true);
  geometry.dispose(); material.dispose();
});

it('tints actual selected surfaces without changing source materials, sides or transparency', () => {
  const material = new MeshStandardMaterial({ color: 0x224466, transparent: true, opacity: .5 });
  const geometry = new PlaneGeometry(), selected = new Mesh(geometry, [material]), other = new Mesh(geometry, material);
  const highlight = createSectionHighlight();
  highlight.set(selected);
  expect(selected.material[0]).not.toBe(material);
  expect(selected.material[0]).toMatchObject({ transparent: true, opacity: .5, side: material.side });
  expect(selected.material[0].color.equals(material.color)).toBe(false);
  expect(other.material).toBe(material);
  expect(material.color.equals(new Color(0x224466))).toBe(true);
  highlight.clear();
  expect(selected.material[0]).toBe(material);
  geometry.dispose(); material.dispose();
});
