'use client';

import React, { useEffect, useRef } from 'react';

interface SwarmParticle {
  x: number;
  y: number;
  vx: number;
  vy: number;
  radiusOffset: number;
  angle: number;
  speed: number;
  size: number;
  alpha: number;
  baseAlpha: number;
  color: string;
}

export const ParticleCanvas: React.FC = () => {
  const canvasRef = useRef<HTMLCanvasElement | null>(null);

  useEffect(() => {
    const canvas = canvasRef.current;
    if (!canvas) return;

    const ctx = canvas.getContext('2d');
    if (!ctx) return;

    let animationFrameId = 0;
    let width = 0;
    let height = 0;
    // Setting canvas.width clears it; when not animating, repaint after a resize.
    let redrawStatic = () => {};

    // Size the drawing buffer to the canvas's *displayed* size (not the window), scaled for
    // high-DPI screens, so particles are not stretched and stay under the cursor.
    const resize = () => {
      const rect = canvas.getBoundingClientRect();
      const dpr = Math.min(window.devicePixelRatio || 1, 2);
      width = Math.max(1, Math.round(rect.width));
      height = Math.max(1, Math.round(rect.height));
      canvas.width = Math.round(width * dpr);
      canvas.height = Math.round(height * dpr);
      ctx.setTransform(dpr, 0, 0, dpr, 0, 0);
      redrawStatic();
    };
    resize();

    // Initial position centered or offset
    let targetX = width * 0.65;
    let targetY = height * 0.4;
    let currentX = targetX;
    let currentY = targetY;
    let isMouseActive = false;

    const handleMouseMove = (e: MouseEvent) => {
      const rect = canvas.getBoundingClientRect();
      targetX = e.clientX - rect.left;
      targetY = e.clientY - rect.top;
      isMouseActive = true;
    };

    const handleMouseLeave = () => {
      isMouseActive = false;
    };

    window.addEventListener('mousemove', handleMouseMove);
    document.documentElement.addEventListener('mouseleave', handleMouseLeave);

    const resizeObserver = new ResizeObserver(resize);
    resizeObserver.observe(canvas);

    const particleColors = ['#60a5fa', '#38bdf8', '#818cf8', '#93c5fd', '#3b82f6'];
    const PARTICLE_COUNT = 110; // Medium-sized particle swarm

    const particles: SwarmParticle[] = [];

    for (let i = 0; i < PARTICLE_COUNT; i++) {
      const radiusOffset = 15 + Math.random() * 160;
      const angle = Math.random() * Math.PI * 2;
      const speed = (Math.random() * 0.02 + 0.005) * (Math.random() < 0.5 ? 1 : -1);
      const baseAlpha = 0.35 + Math.random() * 0.55;

      particles.push({
        x: targetX + Math.cos(angle) * radiusOffset,
        y: targetY + Math.sin(angle) * radiusOffset,
        vx: 0,
        vy: 0,
        radiusOffset,
        angle,
        speed,
        size: Math.random() * 1.8 + 1.2,
        alpha: baseAlpha,
        baseAlpha,
        color: particleColors[Math.floor(Math.random() * particleColors.length)],
      });
    }

    const reducedMotion = window.matchMedia('(prefers-reduced-motion: reduce)').matches;
    let running = false;

    const render = () => {
      // Smooth lerp following cursor
      currentX += (targetX - currentX) * 0.08;
      currentY += (targetY - currentY) * 0.08;

      ctx.clearRect(0, 0, width, height);

      for (let i = 0; i < particles.length; i++) {
        const p = particles[i];

        // Update orbital angle around cursor target
        p.angle += p.speed;

        // Desired target position around cursor swarm
        const desiredX = currentX + Math.cos(p.angle) * p.radiusOffset;
        const desiredY = currentY + Math.sin(p.angle) * p.radiusOffset;

        // Velocity spring physics towards desired position
        p.vx += (desiredX - p.x) * 0.06;
        p.vy += (desiredY - p.y) * 0.06;

        p.vx *= 0.85;
        p.vy *= 0.85;

        p.x += p.vx;
        p.y += p.vy;

        // Render dot
        ctx.save();
        ctx.beginPath();
        ctx.arc(p.x, p.y, p.size, 0, Math.PI * 2);
        ctx.fillStyle = p.color;
        ctx.globalAlpha = isMouseActive ? p.baseAlpha : p.baseAlpha * 0.6;
        ctx.shadowColor = p.color;
        ctx.shadowBlur = 6;
        ctx.fill();
        ctx.restore();
      }

      if (running) {
        animationFrameId = requestAnimationFrame(render);
      }
    };

    // Don't burn CPU/battery while the tab is in the background.
    const handleVisibility = () => {
      cancelAnimationFrame(animationFrameId);
      running = !document.hidden && !reducedMotion;
      if (running) {
        animationFrameId = requestAnimationFrame(render);
      }
    };
    document.addEventListener('visibilitychange', handleVisibility);

    if (reducedMotion) {
      // Settle the swarm and draw a single static frame.
      for (let i = 0; i < 60; i++) render();
      redrawStatic = render;
    } else {
      handleVisibility();
    }

    return () => {
      running = false;
      cancelAnimationFrame(animationFrameId);
      resizeObserver.disconnect();
      window.removeEventListener('mousemove', handleMouseMove);
      document.documentElement.removeEventListener('mouseleave', handleMouseLeave);
      document.removeEventListener('visibilitychange', handleVisibility);
    };
  }, []);

  return (
    <canvas
      ref={canvasRef}
      className="absolute inset-0 w-full h-full pointer-events-none z-0"
    />
  );
};
