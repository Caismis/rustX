"""Regenerate the chart fixture with python-pptx and XlsxWriter."""
from pathlib import Path
from pptx import Presentation
from pptx.chart.data import ChartData
from pptx.enum.chart import XL_CHART_TYPE
from pptx.util import Inches

presentation = Presentation()
slide = presentation.slides.add_slide(presentation.slide_layouts[6])
data = ChartData()
data.categories = ['North', 'East', 'West']
data.add_series('Volume', [30, 70, 50])
slide.shapes.add_chart(XL_CHART_TYPE.COLUMN_CLUSTERED, Inches(1), Inches(1), Inches(8), Inches(5), data)
presentation.save(Path(__file__).with_name('chart.pptx'))
